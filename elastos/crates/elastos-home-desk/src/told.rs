//! What the page tells the view.
use crate::{Icon, Kept, Px, Rect, Start};
use serde::{Deserialize, Serialize};

/// One turn: what happened since the last one, in its order. The next scene
/// names the turn that it answers, so the page knows what the view has seen.
///
/// A person can have Home open in more than one browser tab. Each page has a
/// name of its own and a desktop of its own; one view serves all of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    /// The page, by a name that it made up when it was loaded.
    pub page: String,
    /// One more than the turn before it. The first one has 1.
    pub turn: u64,
    pub told: Vec<Told>,
}

/// The bytes of a turn in the message that the view gets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub home_desk: Turn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Told {
    Screen(Screen),
    Facts(Box<Facts>),
    /// What the view kept last time. Once, at the start.
    Kept(Box<Kept>),
    Did(Did),
    Asked(Asked),
    /// What became of the content of a window or of a rail.
    Content {
        id: String,
        now: ContentNow,
    },
    /// The menus that the app in this window declares.
    Menus {
        id: String,
        menus: Vec<AppMenu>,
    },
    /// What Home found for the words of a [`crate::Want::Find`].
    Found(Box<Found>),
    /// A [`crate::Wish`] is done, or could not be.
    Done {
        wish: u64,
        ok: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Phone,
    Tablet,
    #[default]
    Desktop,
}

/// The area below the bar, and how the person points.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub w: Px,
    pub h: Px,
    pub size: Size,
    /// A finger, not a mouse.
    pub coarse: bool,
    /// The person asked their device for less motion.
    pub calm: bool,
    /// When this day began where the person is, in milliseconds since 1970.
    pub today_ms: u64,
    pub now_ms: u64,
    /// The height that the start screen of a phone has for its tiles, measured
    /// by the page. 0 while it is not on the screen.
    pub tiles_h: Px,
}

/// What this Home has for this person.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Facts {
    /// The name this person chose, or nothing.
    pub person: String,
    /// The name of Home's own settings window, in the person's language.
    #[serde(default)]
    pub this_home: String,
    pub version: String,
    pub update: Update,
    /// What Home says about updates while it knows neither of the two.
    pub update_says: String,
    pub apps: Vec<AppFact>,
    /// The apps that open in a browser tab of their own, listed or not. They
    /// have no window here.
    pub tabs: Vec<String>,
    pub things: Vec<ThingFact>,
    pub news: Vec<NewsFact>,
    pub unread: u32,
    pub attention: u32,
    pub look: Look,
    pub profile: Ready,
    pub recovery: Ready,
    /// The person's files on the desktop were not read yet since Home started.
    pub reading: bool,
    /// This Home has a way to other Homes, so somebody can be invited.
    pub others: bool,
    /// Whether this Home and those of other people can find each other now.
    pub linked: Linked,
    /// Whether Home starts with its computer. Nothing where it has no icon for that.
    pub starts: Option<bool>,
    /// It has an AI model of its own, or can get one.
    pub models: bool,
    /// The person's quiet hours: no message of a friend comes up now.
    pub quiet: bool,
    /// Requests that wait for an answer, and those of them for Wallet.
    pub approvals: u32,
    pub wallet_waits: u32,
    /// Home can look into the person's files.
    pub finds: bool,
    /// People, settings and folders that a search leads to. Files are asked for.
    pub places: Vec<PlaceFact>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Linked {
    /// Home did not say.
    #[default]
    Unknown,
    Yes,
    No,
    /// The person does not use it, or this Home has no way to other Homes.
    Off,
}

/// Something that a search leads to. The page words it in the language of the
/// person, and it alone knows where it leads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceFact {
    pub id: String,
    pub kind: PlaceKind,
    pub title: String,
    pub detail: String,
    /// Words that lead here as well. They are not shown.
    pub words: String,
    pub icon: Icon,
    pub app: String,
    /// A ticket of the page, or 0 for an app that starts with nothing.
    pub start: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    /// Found by its name.
    File,
    /// Found by what is written in it.
    Text,
    Person,
    Setting,
    /// A setting on Home's own page, separate from the System app.
    HomeSetting,
}

/// Home's answer about the files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    /// The words that it is for.
    pub text: String,
    pub files: Vec<PlaceFact>,
    /// How many there are, also those that are not in `files`.
    pub total: u32,
    /// Home still reads files, and more may come.
    pub reading: bool,
    /// Home could not look. That is not the same as nothing found.
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    #[default]
    Unknown,
    Current,
    Available,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ready {
    #[default]
    Unknown,
    Needed,
    /// No Recovery Kit was ever saved.
    Missing,
    /// A Recovery Kit that no longer has everything.
    Outdated,
    /// A recovery that still lacks something of its kit.
    Unfinished,
    Ready,
}

/// How many windows an app wants. Its manifest says it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Windows {
    One,
    /// One that is used again, and more when the person asks for a new one.
    Reused,
    /// A new one for every opening. Menus offer no New Window of their own.
    Each,
    #[default]
    Many,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppFact {
    pub id: String,
    pub title: String,
    pub about: String,
    pub windows: Windows,
    /// Something of the Library that opens like an app, such as a game.
    pub item: bool,
}

/// A file, a folder or the Bin of the person's desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThingFact {
    /// Home's name for it. It is no place on the computer.
    pub id: String,
    pub name: String,
    /// The kind of the file, as Home names it.
    pub about: String,
    pub kind: ThingKind,
    pub can: Vec<ThingUse>,
    /// The app that opens it.
    pub opens: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThingKind {
    Folder,
    File,
    Bin,
    FullBin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThingUse {
    Open,
    /// Show it in the folder where it is.
    Reveal,
    Download,
    Properties,
    EmptyBin,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsFact {
    pub id: String,
    pub app: String,
    pub kind: NewsKind,
    pub title: String,
    pub text: String,
    pub read: bool,
    /// When it happened, by Home. 0: nobody knows.
    pub at_ms: u64,
    /// The person can answer it. A request without an answer waits for the owner.
    pub answers: bool,
    /// The question stands in the window of its app already.
    pub here: bool,
    /// What a wallet request is for, and who asks. Both are Home's own words.
    pub asks: Asks,
    pub asker: Asker,
    /// The ticket of the chat that a friend's message opens, or 0.
    pub start: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asks {
    #[default]
    Unknown,
    Address,
    Message,
    Data,
    Payment,
    Allowance,
    Sale,
    Instruction,
    Transaction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asker {
    #[default]
    Unknown,
    Browser,
    Marketplace,
    Creator,
}

/// The requests that Home knows. Everything else is plain news.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsKind {
    #[default]
    Plain,
    Wallet,
    Right,
    Inspect,
    Web,
    HostedModel,
    Contact,
    Room,
    Service,
    /// An app has a new version. Inbox updates it.
    Update,
    Community,
    /// A message in a chat of two.
    Friend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
    Custom,
}

impl Accent {
    pub const ALL: [(Self, &'static str); 9] = [
        (Self::Blue, "blue"),
        (Self::Purple, "purple"),
        (Self::Pink, "pink"),
        (Self::Red, "red"),
        (Self::Orange, "orange"),
        (Self::Yellow, "yellow"),
        (Self::Green, "green"),
        (Self::Graphite, "graphite"),
        (Self::Custom, "custom"),
    ];
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub theme: Theme,
    pub accent: Accent,
    /// `#rrggbb`, used with [`Accent::Custom`].
    pub accent_custom: String,
    pub dock_auto_hide: bool,
    pub sounds: bool,
    pub focus: bool,
}

/// How the person did it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct With {
    pub shift: bool,
    /// Ctrl, or Cmd on a Mac.
    pub more: bool,
    pub touch: bool,
    pub key: bool,
    /// What this button brings was not in front when the person pressed. It may
    /// be by now, all by itself: the press still means "bring it", and never
    /// "put it away".
    #[serde(default)]
    pub behind: bool,
}

/// What a person did. An id is one that the scene named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Did {
    Press {
        id: String,
        with: With,
    },
    /// Two presses: a title bar, an icon.
    Double {
        id: String,
    },
    /// The right button, a held finger or the menu key. Nothing named is the
    /// empty desktop.
    Menu {
        id: Option<String>,
        x: Px,
        y: Px,
    },
    /// What stands in a field now.
    Type {
        id: String,
        text: String,
    },
    /// Enter in a field, or a field that was left.
    Send {
        id: String,
        text: String,
    },
    Key(Key),
    /// A window was dragged or resized. The page kept the limits of the scene.
    Place {
        id: String,
        to: Rect,
    },
    /// Something was dropped: on a place of the scene, or on the desktop.
    Drop {
        id: String,
        on: Option<String>,
        x: Px,
        y: Px,
    },
    /// A frame was drawn over these icons.
    Sweep {
        ids: Vec<String>,
    },
    /// The pointer is over this element of an open list.
    Over {
        id: String,
    },
    /// The pointer rests at the edge where Wallet comes in, or has left it.
    Edge {
        inside: bool,
    },
    /// The keyboard went to the icons of the desktop, or away from them.
    Icons {
        here: bool,
    },
    /// A press inside the content of a window. The page saw only where.
    Into {
        id: String,
    },
    /// A press beside everything that is open.
    Away,
    /// The way back of a phone.
    Back,
    Swipe(Swipe),
    /// Something of the scene that lasts a while is over, such as a notice.
    Passed {
        id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Swipe {
    /// To the next space or page, and to the one before.
    Next,
    Before,
    /// Up from the title bar of a phone's window: all windows.
    Overview,
    /// Up from the handle at the lower edge of a phone.
    Dock,
}

/// The keys of the desktop. The page knows which keyboard gives which of them,
/// and takes only those that the scene names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Search,
    Overview,
    Shortcuts,
    Close,
    Minimize,
    /// The next window, and the switcher that shows all of them.
    Cycle,
    Switch,
    SwitchBack,
    /// The key that held the switcher open was let go.
    SwitchDone,
    SnapLeft,
    SnapRight,
    Grow,
    Shrink,
    SpaceBefore,
    SpaceNext,
    Peek,
    Escape,
    Enter,
    Up,
    Down,
    Left,
    Right,
    /// The arrows with Shift, for a small step.
    SmallUp,
    SmallDown,
    SmallLeft,
    SmallRight,
    All,
}

/// Home or an app wants a window for this app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    pub app: String,
    pub title: String,
    /// What the app starts with. Only the page knows more than its number.
    pub start: Start,
    /// An open window of this app cannot take it, such as a file choice that
    /// belongs to another app.
    pub own_window: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentNow {
    /// A rail that stayed mounted across a view restart, and whether it was shown.
    Beside(bool),
    Opening,
    /// Home supplied its own page, also when the System app could not start.
    HomePage,
    /// It is there. The title is the one that Home gave it.
    Open {
        title: String,
    },
    /// It did not start. The words are for the person.
    Refused {
        words: String,
        again: bool,
    },
    /// The app or Home ended it.
    Gone,
    /// It could not end yet, such as a Browser page that is still closing.
    Stays,
    /// It stays open, and says in its window what the person would lose.
    Unsaved,
    /// The app says how large its content is.
    Fits {
        w: Px,
        h: Px,
    },
    /// The app has the keyboard.
    Focused,
    /// Wallet says whether its balances are hidden.
    Hides(bool),
    /// What the app counts for the person, on its icon in the Dock.
    Counts(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppMenu {
    pub title: String,
    pub items: Vec<AppMenuItem>,
}

/// A line between two groups has no command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppMenuItem {
    pub label: String,
    pub command: String,
    pub enabled: bool,
}
