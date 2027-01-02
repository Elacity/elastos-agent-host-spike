//! What an app says and hears, as plain values. The WIT file is the contract;
//! these are the same words for whoever checks, keeps or sends them.

macro_rules! words {
    ($($item:item)*) => { $(
        #[derive(Clone, Debug, PartialEq, Eq)]
        #[cfg_attr(any(test, feature = "serde"), derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(any(test, feature = "serde"), serde(rename_all = "snake_case", deny_unknown_fields))]
        $item
    )* };
}

/// A small set, written as one number.
macro_rules! flags {
    ($(#[$doc:meta])* $name:ident { $($flag:ident = $bit:literal),* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        #[cfg_attr(any(test, feature = "serde"), derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(any(test, feature = "serde"), serde(transparent))]
        pub struct $name(pub u8);

        impl $name {
            $(pub const $flag: Self = Self($bit);)*
            pub const ALL: u8 = 0 $(| $bit)*;

            pub fn has(self, flag: Self) -> bool {
                self.0 & flag.0 == flag.0
            }

            pub fn with(self, flag: Self, on: bool) -> Self {
                if on { Self(self.0 | flag.0) } else { self }
            }
        }

        impl std::ops::BitOr for $name {
            type Output = Self;
            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }
    };
}

flags!(Style { STRONG = 1, EMPHASIS = 2, CODE = 4, STRIKE = 8, QUIET = 16 });
flags!(
    /// What may be dropped on an element.
    Drops { ROWS = 1, FILES = 2 }
);
flags!(
    /// What a moving picture hears from the person.
    Inputs { KEYS = 1, TEXT = 2, POINTER = 4, PAD = 8 }
);

words! {
    #[derive(Copy, Default)]
    pub enum Tone { #[default] Neutral, Accent, Good, Warning, Bad }

    #[derive(Copy)]
    pub enum MomentLook { Day, Clock, DayAndClock, Ago }

    #[derive(Copy)]
    pub struct Moment { pub at_ms: u64, pub look: MomentLook }

    #[derive(Default)]
    pub struct Span {
        pub text: String,
        pub style: Style,
        pub link: Option<String>,
        pub when: Option<Moment>,
    }

    pub enum Picture { File(String), Own(String), Home(String) }

    pub struct Badge { pub label: String, pub tone: Tone }

    pub struct FileRef {
        pub grant: String,
        pub name: String,
        pub size: u64,
        pub media_type: String,
        pub may_change: bool,
    }

    #[derive(Copy)]
    pub enum Arrangement { Column, Row, Grid, Toolbar, Card, Section, Bullets, Numbers }

    pub struct Group {
        pub label: String,
        pub arrangement: Arrangement,
        pub accepts: Drops,
        pub scrolls: bool,
    }

    pub struct Split { pub side_label: String, pub main_label: String, pub main_shown: bool }

    pub struct Form { pub label: String, pub send_label: String, pub enabled: bool }

    #[derive(Copy)]
    pub enum TextRole { Heading(u8), Paragraph, Code, Quote, Caption }

    pub struct Text { pub role: TextRole, pub spans: Vec<Span> }

    #[derive(Copy)]
    pub enum Size { Small, Medium, Large, Full }

    pub struct Image { pub source: Picture, pub alt: String, pub size: Size }

    #[derive(Copy)]
    pub enum Look { Plain, Primary, Quiet, Danger }

    pub struct Button {
        pub label: String,
        pub icon: Option<String>,
        pub look: Look,
        pub enabled: bool,
        pub menu: Option<String>,
        pub copies: Option<String>,
        pub badge: Option<Badge>,
    }

    pub struct Toggle { pub label: String, pub on: bool, pub enabled: bool }

    pub struct OptionRow {
        pub key: String,
        pub label: String,
        pub detail: String,
        pub icon: Option<String>,
    }

    #[derive(Copy)]
    pub enum ChoiceLook { Menu, Radio, Segments }

    pub struct Choice {
        pub label: String,
        pub look: ChoiceLook,
        pub options: Vec<OptionRow>,
        pub chosen: Vec<String>,
        pub many: bool,
        pub enabled: bool,
    }

    #[derive(Copy)]
    pub enum FieldKind { Line, Lines, Search, Number, Date, Email, WebAddress }

    #[derive(Copy)]
    pub enum Tells { OnSend, WhileTyping }

    pub struct Field {
        pub label: String,
        pub kind: FieldKind,
        pub value: String,
        pub hint: String,
        pub max_bytes: u32,
        pub enabled: bool,
        pub required: bool,
        pub problem: String,
        pub tells: Tells,
    }

    pub struct Editor {
        pub label: String,
        pub read_only: bool,
        pub wraps: bool,
        pub fixed_width: bool,
    }

    pub struct Slider {
        pub label: String,
        pub value: i64,
        pub least: i64,
        pub most: i64,
        pub step: i64,
        pub enabled: bool,
    }

    pub struct Tabs { pub label: String, pub chosen: String }

    pub struct Page { pub label: String, pub icon: Option<String>, pub badge: Option<Badge> }

    pub struct MenuItem {
        pub id: String,
        pub label: String,
        pub icon: Option<String>,
        pub enabled: bool,
        pub checked: Option<bool>,
        pub danger: bool,
        pub copies: Option<String>,
        pub menu: Option<String>,
    }

    pub struct Menu { pub label: String, pub items: Vec<MenuItem> }

    pub struct Dialog {
        pub title: String,
        pub confirm: String,
        pub cancel: String,
        pub danger: bool,
        pub enabled: bool,
    }

    #[derive(Copy)]
    pub enum RowsLook { List, Table, Tiles, Messages }

    #[derive(Copy)]
    pub enum ColumnWidth { Narrow, Medium, Wide }

    pub struct Column {
        pub key: String,
        pub label: String,
        pub width: ColumnWidth,
        pub sorts: bool,
        pub at_end: bool,
        pub on_phone: bool,
    }

    #[derive(Copy)]
    pub enum Choose { None, One, Many }

    pub struct Sort { pub column: String, pub down: bool }

    pub struct Rows {
        pub label: String,
        pub look: RowsLook,
        pub columns: Vec<Column>,
        pub version: u64,
        pub total: u32,
        pub choose: Choose,
        pub chosen: Vec<String>,
        pub sort: Option<Sort>,
        pub opens: bool,
        pub drags: bool,
        pub accepts: Drops,
        pub menu: Option<String>,
        pub empty: String,
        pub show: Option<u32>,
    }

    pub struct Progress { pub label: String, pub done: u64, pub of: u64, pub cancel: bool }

    pub struct Status { pub text: String, pub tone: Tone }

    #[derive(Copy)]
    pub enum Pick { OneFile, ManyFiles }

    pub struct FileButton {
        pub label: String,
        pub icon: Option<String>,
        pub pick: Pick,
        pub accepts: Vec<String>,
        pub may_change: bool,
        pub enabled: bool,
    }

    pub struct Surface {
        pub label: String,
        pub width: u32,
        pub height: u32,
        pub inputs: Inputs,
        pub sound: bool,
        /// The picture of one of Home's services. Home draws it by itself.
        pub shows: Option<String>,
    }

    pub enum Body {
        Group(Group),
        Split(Split),
        Form(Form),
        Text(Text),
        Image(Image),
        Badge(Badge),
        Rule,
        Button(Button),
        Toggle(Toggle),
        Choice(Choice),
        Field(Field),
        Editor(Editor),
        Slider(Slider),
        Tabs(Tabs),
        Page(Page),
        Menu(Menu),
        Dialog(Dialog),
        Rows(Rows),
        Progress(Progress),
        Status(Status),
        FileButton(FileButton),
        Surface(Surface),
    }

    #[derive(Copy)]
    pub enum ShownOn { EveryWidth, WideOnly, PhoneOnly }

    pub struct Element {
        pub id: String,
        pub parent: Option<String>,
        pub shown_on: ShownOn,
        pub body: Body,
    }

    pub enum Edit { Put(Element), PutBefore(Element, String), Remove(String) }

    pub struct RowButton { pub id: String, pub label: String, pub icon: Option<String> }

    pub struct Row {
        pub key: String,
        pub cells: Vec<Vec<Span>>,
        pub picture: Option<Picture>,
        pub picture_alt: String,
        pub icon: Option<String>,
        pub badges: Vec<Badge>,
        pub buttons: Vec<RowButton>,
        pub own: bool,
        pub level: u8,
        pub unfolded: Option<bool>,
        pub enabled: bool,
    }

    pub struct RowsPart { pub id: String, pub version: u64, pub first: u32, pub rows: Vec<Row> }

    #[derive(Copy)]
    pub enum WindowWidth { Compact, Medium, Wide }

    pub struct WindowSpec { pub title: String, pub width: WindowWidth }

    pub enum Value { Text(String), On(bool), Chosen(Vec<String>), Number(i64) }

    pub struct FormValue { pub id: String, pub value: Value }

    pub enum Dropped { Rows(String, Vec<String>), Files(Vec<FileRef>) }

    pub struct KeyPress { pub code: String, pub text: String, pub down: bool, pub repeated: bool }

    #[derive(Copy)]
    pub enum PointerKind { Move, Down, Up, Wheel, Leave }

    #[derive(Copy)]
    pub struct Pointer {
        pub kind: PointerKind,
        pub x: u32,
        pub y: u32,
        pub buttons: u8,
        pub wheel_x: i32,
        pub wheel_y: i32,
    }

    #[derive(Copy)]
    pub struct Pad {
        pub buttons: u32,
        pub left_x: i16,
        pub left_y: i16,
        pub right_x: i16,
        pub right_y: i16,
    }

    #[derive(Copy)]
    pub enum Why { Denied, NotFound, Invalid, Unavailable, Timeout, Conflict, Internal }

    /// Why Home did not do what the app asked. The text is for a person.
    pub struct Refused { pub why: Why, pub said: String }

    pub enum Ending { Done(u64), Failed(Refused), Cancelled }

    pub enum Happening {
        Pressed(String),
        RowPressed(String, String, String),
        RowOpened(String, String),
        RowUnfolded(String, String, bool),
        RowsChosen(String, Vec<String>),
        Sorted(String, String, bool),
        Toggled(String, bool),
        Chosen(String, Vec<String>),
        Typed(String, String),
        Slid(String, i64),
        FormSent(String, Vec<FormValue>),
        PageShown(String, String),
        Confirmed(String),
        Left(String),
        Edited(String, u64),
        Selected(String, u32, u32),
        DroppedOn(String, Option<String>, Dropped),
        FilesChosen(String, Vec<FileRef>),
        FilesRefused(String, String),
        Key(String, KeyPress),
        Pointer(String, Pointer),
        Pad(String, Pad),
        RowsWanted(String, u64, u32, u32),
        WindowShown(WindowWidth),
        WindowHidden,
        WindowClosed,
        SurfaceActive(String, bool),
        Moved(u64, u64, Option<u64>),
        Ended(u64, Ending),
        ServiceChanged(String),
    }

    pub struct Event { pub window: u32, pub press: Option<u64>, pub what: Happening }

    pub struct TextPart { pub revision: u64, pub total: u32, pub text: String }

    #[derive(Copy)]
    pub struct Mark { pub from: u32, pub to: u32, pub tone: Tone }

    pub enum Target { Library, Device, Over(String) }

    pub struct NewFile {
        pub name: String,
        pub media_type: String,
        pub size: u64,
        pub target: Target,
    }

    #[derive(Copy, Hash, PartialOrd, Ord)]
    pub enum Service { Contacts, Profile, Inbox, Library, Catalog, Assistant, Settings, Wallet, Browser }

    /// Its params travel beside it.
    pub enum Work {
        Provider { resource: String, operation: String, grant: Option<String> },
        Service { service: Service, operation: String },
    }

    #[derive(Copy)]
    pub enum Pixels { Rgba8, Rgb565, Jpeg, Webp, Png }

    #[derive(Copy)]
    pub struct Area { pub x: u32, pub y: u32, pub width: u32, pub height: u32 }

    /// One call of an app. Long bytes travel beside it: the part of a file or a
    /// picture, params, a start value, a frame, samples.
    pub enum Call {
        Present { window: u32, elements: Vec<Element> },
        Change { window: u32, edits: Vec<Edit> },
        PutRows { window: u32, part: RowsPart },
        NextEvents { wait_ms: u32 },
        OpenWindow { window: WindowSpec },
        NameWindow { window: u32, title: String },
        CloseWindow { window: u32 },
        Focus { window: u32, id: String },
        ReadText { window: u32, id: String, from: u32, max: u32 },
        WriteText { window: u32, id: String, seen: u64, from: u32, to: u32 },
        SelectText { window: u32, id: String, from: u32, to: u32 },
        MarkText { window: u32, id: String, seen: u64, marks: Vec<Mark> },
        PutPicture { name: String, media_type: String, total: u32, from: u32 },
        ForgetPicture { name: String },
        ReadFile { file: String, from: u64, max: u32 },
        StartSave { press: Option<u64>, file: NewFile },
        PutSave { save: u64, from: u64 },
        CancelSave { save: u64 },
        StartTask { work: Work },
        ReadTask { task: u64, from: u64, max: u32 },
        CancelTask { task: u64 },
        Ask { service: Service, operation: String },
        Copy { press: u64 },
        OpenApp { press: u64, app: String },
        Badge { count: u32 },
        Show { window: u32, id: String, pixels: Pixels, area: Area },
        Play { window: u32, id: String, rate: u32, channels: u8 },
    }

    /// What Home answers. Long bytes travel beside it here as well.
    pub enum Reply {
        Nothing,
        Number(u64),
        Yes(bool),
        Events(Vec<Event>),
        /// The same, each with the revision that the person had in front of them.
        Seen(Vec<(u64, Event)>),
        Text(TextPart),
        Bytes,
    }
}

impl Service {
    pub const ALL: [Self; 9] = [
        Self::Contacts,
        Self::Profile,
        Self::Inbox,
        Self::Library,
        Self::Catalog,
        Self::Assistant,
        Self::Settings,
        Self::Wallet,
        Self::Browser,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Contacts => "contacts",
            Self::Profile => "profile",
            Self::Inbox => "inbox",
            Self::Library => "library",
            Self::Catalog => "catalog",
            Self::Assistant => "assistant",
            Self::Settings => "settings",
            Self::Wallet => "wallet",
            Self::Browser => "browser",
        }
    }

    /// Browser belongs to the app of that name of this release, and Home's
    /// door refuses it to every other. For all else the person is asked.
    pub fn needs_a_right(self) -> bool {
        self != Self::Browser
    }

    /// What a person allows an app: `elastos://home/contacts`.
    pub fn resource(self) -> String {
        match self {
            Self::Contacts => "elastos://home/contacts",
            Self::Profile => "elastos://home/profile",
            Self::Inbox => "elastos://home/inbox",
            Self::Library => "elastos://home/library",
            Self::Catalog => "elastos://home/catalog",
            Self::Assistant => "elastos://home/assistant",
            Self::Settings => "elastos://home/settings",
            Self::Wallet => "elastos://home/wallet",
            Self::Browser => "elastos://home/browser",
        }
        .into()
    }
}

impl Refused {
    pub fn new(why: Why, said: impl Into<String>) -> Self {
        let said = said.into();
        Self { why, said }
    }

    pub fn invalid(said: impl Into<String>) -> Self {
        Self::new(Why::Invalid, said)
    }

    pub fn denied(said: impl Into<String>) -> Self {
        Self::new(Why::Denied, said)
    }

    pub fn not_found(said: impl Into<String>) -> Self {
        Self::new(Why::NotFound, said)
    }

    pub fn conflict(said: impl Into<String>) -> Self {
        Self::new(Why::Conflict, said)
    }

    pub fn unavailable(said: impl Into<String>) -> Self {
        Self::new(Why::Unavailable, said)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.said)
    }
}

impl std::error::Error for Refused {}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            text,
            ..Self::default()
        }
    }
}

impl Body {
    /// Whether other elements may stand in it.
    pub fn holds(&self) -> bool {
        matches!(
            self,
            Self::Group(_)
                | Self::Split(_)
                | Self::Form(_)
                | Self::Tabs(_)
                | Self::Page(_)
                | Self::Dialog(_)
        )
    }
}

impl Default for Row {
    fn default() -> Self {
        Self {
            key: String::new(),
            cells: Vec::new(),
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
}

/// A row, said step by step.
impl Row {
    pub fn new(key: impl Into<String>, first_cell: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            cells: vec![vec![Span::plain(first_cell)]],
            ..Self::default()
        }
    }

    /// The next cell.
    pub fn cell(self, text: impl Into<String>) -> Self {
        self.rich_cell(vec![Span::plain(text)])
    }

    pub fn rich_cell(mut self, spans: Vec<Span>) -> Self {
        self.cells.push(spans);
        self
    }

    pub fn picture(mut self, picture: Picture, alt: impl Into<String>) -> Self {
        self.picture = Some(picture);
        self.picture_alt = alt.into();
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn badge(mut self, label: impl Into<String>, tone: Tone) -> Self {
        let label = label.into();
        self.badges.push(Badge { label, tone });
        self
    }

    pub fn button(mut self, id: &str, label: &str, icon: Option<&str>) -> Self {
        self.buttons.push(RowButton {
            id: id.into(),
            label: label.into(),
            icon: icon.map(Into::into),
        });
        self
    }

    /// A message that this person wrote.
    pub fn mine(mut self, mine: bool) -> Self {
        self.own = mine;
        self
    }

    /// How deep it stands in a tree. `unfolded`: something stands below it,
    /// shown or not.
    pub fn level(mut self, level: u8, unfolded: Option<bool>) -> Self {
        self.level = level;
        self.unfolded = unfolded;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Span {
    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        Self {
            style,
            ..Self::plain(text)
        }
    }

    /// A web address. Home asks before it opens it.
    pub fn link(text: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            link: Some(address.into()),
            ..Self::plain(text)
        }
    }

    /// A point in time, in milliseconds since 1970. Home writes it out.
    pub fn time(at_ms: u64, look: MomentLook) -> Self {
        Self {
            when: Some(Moment { at_ms, look }),
            ..Self::default()
        }
    }
}
