//! What the view shows, whole, after every turn.
use crate::{Accent, Key, Layout, Px, Rect, Session, Theme, ThingUse};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// The page it is for.
    pub page: String,
    /// The last [`crate::Turn`] that this scene answers.
    pub turn: u64,
    /// The view does not know this page, since it was started again or has
    /// served many others. The page tells everything once more.
    pub lost: bool,
    pub desk: DeskRules,
    pub space: Space,
    pub bar: Bar,
    pub icons: Vec<IconSpot>,
    /// Said where the icons stand: the files are still being read, or where the
    /// apps are while nothing lies there.
    pub icons_note: String,
    /// Drawn in this order, the last one in front.
    pub windows: Vec<Window>,
    /// Apps beside the windows: Wallet, Inbox, Assistant. Their content lives
    /// for as long as they are named here, shown or not.
    pub rails: Vec<Rail>,
    pub dock: Dock,
    /// The start screen of a phone.
    pub home: Option<PhoneHome>,
    /// The way back of a phone leads somewhere here. Otherwise it leaves Home.
    pub back: bool,
    pub panels: Vec<Panel>,
    pub toast: Option<Toast>,
    /// One of Home's own reminders. It is no news that somebody waits for, so it
    /// has a place of its own and never lies over anything.
    pub reminder: Option<Toast>,
    /// What the person moves with the keys now, and where it is.
    pub moving: Option<Moving>,
    /// The keys that the desktop takes now. Every other key goes its own way.
    pub keys: Vec<Key>,
    /// Where the keyboard goes: an element, a window for its app, or `panel`
    /// for what is open in front.
    pub focus: Option<String>,
    /// The turn that moved it. The page moves it once for each.
    pub focus_turn: u64,
    /// Said by a screen reader when it is another text than before.
    pub say: String,
    pub wishes: Vec<Wish>,
}

/// Something is held and moved with the arrow keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Moving {
    /// The element that is held.
    pub id: String,
    pub text: String,
}

/// Limits that the page keeps by itself while a person drags. The result comes
/// back as one [`crate::Did`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeskRules {
    pub least_w: Px,
    pub least_h: Px,
    /// Space that a resized window leaves free at each side.
    pub side: Px,
    pub top: Px,
    pub bottom: Px,
    /// How much of a dragged window stays in sight.
    pub keep_w: Px,
    pub keep_h: Px,
    pub snaps: Vec<Snap>,
    pub icon_w: Px,
    pub icon_h: Px,
}

/// While the pointer is inside `edge`, a dragged window would go to `to`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snap {
    /// The name of the place, for [`crate::Did::Drop`].
    pub id: String,
    pub edge: Rect,
    pub to: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
    #[default]
    Desktop,
    /// One window that fills the screen.
    Window,
    /// The room of the Assistant.
    Room,
}

/// The space in front of the person, and its place among the others. The page
/// uses the place only to slide to the right side.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Space {
    pub id: String,
    pub kind: SpaceKind,
    pub at: u32,
    pub of: u32,
    /// The names of its neighbours, or nothing where it is the only one.
    pub before: String,
    pub next: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bar {
    pub shown: bool,
    /// The app in front.
    pub title: String,
    /// The menus of that app.
    pub menus: Vec<Cell>,
    /// Home's own menu, at the left end.
    pub home: Cell,
    /// Buttons at the right end.
    pub items: Vec<Cell>,
}

/// A picture that the page has. A view names it and never gives one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Icon {
    /// The icon of this app.
    App(String),
    Named(IconName),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconName {
    Home,
    Apps,
    Assistant,
    Folder,
    File,
    FileText,
    FilePdf,
    FileImage,
    FileVideo,
    FileAudio,
    FileZip,
    Person,
    Bin,
    FullBin,
    Search,
    Inbox,
    Wallet,
    Overview,
    FullScreen,
    Status,
    Settings,
    Info,
    Desktop,
    Keyboard,
    Lock,
    Key,
    Leave,
    Market,
    List,
    Grid,
    Refresh,
    Eye,
    Activity,
    Window,
    Close,
    Add,
    Check,
}

/// An icon on the desktop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IconSpot {
    pub id: String,
    pub label: String,
    pub icon: Icon,
    pub x: Px,
    pub y: Px,
    pub selected: bool,
    /// Its name stands in a field.
    pub editing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placed {
    #[default]
    Free,
    Maximized,
    Left,
    Right,
    Nw,
    Ne,
    Sw,
    Se,
    /// In a space of its own.
    FullScreen,
}

/// How the title bar and the app's own first row share the space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Chrome {
    #[default]
    Standard,
    /// The app has a column at the left, and the buttons stand over it.
    Sidebar,
    /// Title bar and app are one area.
    Joined,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Closing {
    #[default]
    No,
    /// Closing takes a moment. The window waits.
    Waiting,
    /// It could not close. The button tries again.
    Again,
    /// It says that something in it is not saved. The next press closes it.
    Unsaved,
}

/// What an app starts with. A number or a name is the page's own, and the page
/// alone knows what it stands for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Start {
    #[default]
    Nothing,
    Ticket(u64),
    Kept(String),
    Settings(SettingsPage),
    Thing {
        id: String,
        r#use: ThingUse,
    },
    /// The words that a person wrote in Search, for an app that looks further.
    Words(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsPage {
    Personalization,
    Security,
    About,
    /// About on Home's own page.
    Home,
    Update,
    /// Passkeys and Recovery, on Home's own page.
    Passkeys,
    /// A ticket for Home's own page, separate from the System app.
    Page(u64),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub id: String,
    pub app: String,
    pub title: String,
    pub start: Start,
    pub place: Rect,
    pub placed: Placed,
    /// Where it stands when it is free again.
    pub free: Rect,
    /// On the screen. A window that is put away or in another space keeps its
    /// content.
    pub shown: bool,
    pub focused: bool,
    pub chrome: Chrome,
    pub moves: bool,
    pub closing: Closing,
    /// Said in the window instead of a content that did not start.
    pub note: Option<Note>,
    /// Its place while all windows are shown side by side.
    pub tile: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub title: String,
    pub text: String,
    /// The button that tries again, when there is a point in it.
    pub again: Option<Cell>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailKind {
    /// At the right edge, over the windows.
    #[default]
    Side,
    /// The whole screen below the bar.
    Room,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rail {
    pub id: String,
    pub app: String,
    pub title: String,
    pub kind: RailKind,
    pub start: Start,
    pub shown: bool,
    pub buttons: Vec<Cell>,
    pub note: Option<Note>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dock {
    pub shown: bool,
    /// Under the lower edge until the pointer or a swipe brings it up.
    pub tucked: bool,
    pub items: Vec<DockItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DockItem {
    pub id: String,
    pub label: String,
    /// The whole sentence for a screen reader.
    pub says: String,
    pub icon: Icon,
    /// How many windows it has.
    pub open: u32,
    pub active: bool,
    pub badge: String,
    /// A line stands before it.
    pub gap: bool,
    /// It can be dragged to another place.
    pub drags: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhoneHome {
    pub shown: bool,
    pub pages: Vec<Vec<HomeTile>>,
    pub page: u32,
    pub columns: u32,
    pub rows: u32,
    /// The tiles can be moved.
    pub editing: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeTile {
    pub id: String,
    pub label: String,
    pub icon: Icon,
}

/// How a panel looks and where it stands. What is in it is the same for all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    /// Beside an element or a point.
    Menu,
    /// All apps, over the Dock.
    Apps,
    /// Search, in the middle of the screen.
    Search,
    /// The next window, while a key is held.
    Switcher,
    /// The row of spaces over the tiles of all windows.
    Overview,
    /// Date and news, under the clock.
    History,
    /// Settings of the desktop, under their button.
    Status,
    /// A card in the middle: About, Shortcuts.
    Card,
    /// The first day: what would you like to do first?
    Welcome,
    /// A larger look at one thing.
    Peek,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub id: String,
    pub kind: PanelKind,
    pub label: String,
    /// The element it belongs to.
    pub near: Option<String>,
    pub at: Option<Point>,
    /// Nothing else can be used while it is there.
    pub modal: bool,
    pub field: Option<Field>,
    pub parts: Vec<Part>,
    /// The cell that Enter would press.
    pub chosen: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: Px,
    pub y: Px,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Rows,
    Grid,
    /// Coloured dots, one of them chosen.
    Dots,
    /// Buttons side by side, one of them chosen.
    Segments,
    /// Small desktops side by side.
    Spaces,
    /// Buttons in one line.
    Line,
    /// Numbered steps.
    Steps,
    /// Date, time and month. The page writes them by itself.
    Calendar,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub label: String,
    pub shape: Shape,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellKind {
    #[default]
    Button,
    Switch,
    Choice,
    /// Words only.
    Text,
    Heading,
    Line,
    /// Shows the time. The page writes it.
    Clock,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub kind: CellKind,
    pub icon: Option<Icon>,
    pub badge: String,
    /// On, chosen, finished or open.
    pub on: bool,
    pub enabled: bool,
    /// The one that is most likely meant.
    pub main: bool,
    pub danger: bool,
    /// A time to show beside it.
    pub at_ms: Option<u64>,
    /// The keys that do the same, in words.
    pub keys: String,
    pub drags: bool,
    /// The windows of a space, for a small picture of it.
    pub windows: Vec<Mini>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mini {
    pub app: String,
    pub place: Rect,
}

/// A notice that goes away by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Toast {
    pub id: String,
    pub title: String,
    pub text: String,
    pub button: Cell,
    pub close: String,
    pub for_ms: u32,
}

/// Something that only the page can do. It is done once and answered with
/// [`crate::Told::Done`]; until then it stays in the scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    /// One more than the wish before it.
    pub id: u64,
    /// The turn with the press or key of the person that led to it; 0 is none.
    /// The page does what [`Want::needs_the_person`] only for a turn in which a
    /// person did something a moment ago.
    pub because: u64,
    pub want: Want,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Want {
    /// End the content of a window or of a rail.
    Close {
        id: String,
    },
    /// Start the content of a window again.
    Again {
        id: String,
    },
    /// An app opens in a browser tab of its own. Home asks the browser for it.
    Tab {
        app: String,
        start: Start,
    },
    /// An open app shows something else.
    Turn {
        id: String,
        start: Start,
    },
    /// A command from the app's own menu.
    Command {
        id: String,
        command: String,
    },
    /// One of the few buttons that Home gives a rail.
    Rail {
        id: String,
        ask: RailAsk,
    },
    Keep(Box<Keep>),
    /// Home looks for files with these words. Nothing: it reads the folders anew,
    /// since somebody is about to look for something.
    Find(String),
    Look(LookChange),
    Sound(Sound),
    /// System shows the step that saves the Recovery Kit, in this window.
    SaveRecoveryKit {
        id: String,
    },
    Lock,
    HomeKeys,
    SignOut,
}

/// What the page writes down for next time. A part that is not named stays.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    pub layout: Option<Layout>,
    pub session: Option<Session>,
    pub recent: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LookChange {
    Theme(Theme),
    Accent(Accent),
    AccentCustom(String),
    DockAutoHide(bool),
    Sounds(bool),
    Focus(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailAsk {
    Refresh,
    Activity,
    Settings,
    HideBalances,
    CloseOverlays,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sound {
    Notice,
    Bin,
    Problem,
}
