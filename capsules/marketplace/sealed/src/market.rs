//! Marketplace itself: what it knows, what the person did, what it asks of
//! Home, and what comes back. Nothing here waits: a question to Home is put on
//! a list, and its answer comes in like everything else that happens. So a
//! slow answer never holds up a press.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use elastos_capsule_os::v3::{text_in, FormValue, Happening, Refused, Value as Input, Why};
use serde_json::{json, Value};

#[path = "sale/mod.rs"]
pub(crate) mod sale;

use crate::copies::{self, Copies, Copy, Draft};
use crate::media::{
    self, Access, Adoption, Bought, Channel, Group, Item, Listing, Opens, Stage, Terms, Viewer,
    Wait,
};
use crate::pass::{self, Pass, Press};
use crate::store::{self, App, Kind, Model, Offer, Runtime, Service, Shared, Webspace};
use crate::watch::{Said, Watch};
use crate::words::{self, price_sort, Coin};

/// Rows of one kind on the first page, before "See all".
pub const SHELF: usize = 9;
/// How often the apps that other people publish are looked for.
const LOOK_FOR_APPS: u64 = 20_000;
/// How often a purchase is looked at, and for how long by itself.
const LOOK_AT_PURCHASE: u64 = 4_000;
const PURCHASE_FOR: u64 = 15 * 60_000;
/// A first look at the market that fails is made once more after this.
const MARKET_AGAIN: u64 = 2_000;
/// How long one look at the market stays good.
const MARKET_GOOD_FOR: u64 = 5 * 60_000;
const LOOK_AT_MODEL: u64 = 1_500;
const MOST_MODEL_WAIT: u64 = 10_000;
/// A model that is looked at in vain for so long waits for the person.
const MODEL_GIVES_UP: u64 = 60_000;
/// Finishing takes seconds. After this long the person may try again.
const FINISHING_FOR: u64 = 120_000;
/// Titles and covers that one question asks for.
const FACTS_AT_ONCE: usize = 32;
/// Channels that one question asks about.
const CHANNELS_AT_ONCE: usize = 64;
/// Texts with minutes in them are written again this often.
const COUNTDOWN: u64 = 30_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    #[default]
    Discover,
    Installed,
    /// Numbered copies, while the owner has them switched on.
    Copies,
    Media,
    Apps,
    Viewers,
    Models,
    Content,
}

impl Place {
    pub const ALL: [Self; 8] = [
        Self::Discover,
        Self::Installed,
        Self::Copies,
        Self::Media,
        Self::Apps,
        Self::Viewers,
        Self::Models,
        Self::Content,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Discover => "discover",
            Self::Installed => "installed",
            Self::Copies => "copies",
            Self::Media => "media",
            Self::Apps => "apps",
            Self::Viewers => "viewers",
            Self::Models => "models",
            Self::Content => "content",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Discover => "Discover",
            Self::Installed => "Installed",
            Self::Copies => "Your copies",
            Self::Media => "Media",
            Self::Apps => "Apps",
            Self::Viewers => "Viewers",
            Self::Models => "Models",
            Self::Content => "Content",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|place| place.id() == id)
    }

    fn kind(self) -> Option<Kind> {
        match self {
            Self::Apps => Some(Kind::App),
            Self::Viewers => Some(Kind::Viewer),
            Self::Content => Some(Kind::Content),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Explore,
    Shops,
    Mine,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Explore, Self::Shops, Self::Mine];

    pub fn id(self) -> &'static str {
        match self {
            Self::Explore => "explore",
            Self::Shops => "shops",
            Self::Mine => "mine",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Explore => "Explore",
            Self::Shops => "Shops",
            Self::Mine => "My listings",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Newest,
    Cheapest,
    Dearest,
    Title,
}

impl Order {
    pub const ALL: [(&'static str, &'static str, Self); 4] = [
        ("newest", "Newest first", Self::Newest),
        ("price-up", "Price: low to high", Self::Cheapest),
        ("price-down", "Price: high to low", Self::Dearest),
        ("title", "Title A–Z", Self::Title),
    ];
}

/// Something that Home is asked for: what is known of it, whether an answer is
/// on its way, and why there is none.
#[derive(Clone, Debug)]
pub struct Load<T> {
    pub here: Option<T>,
    pub loading: bool,
    pub problem: Option<String>,
    /// Something changed after the question went out, so its answer is old.
    old: bool,
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Self {
            here: None,
            loading: false,
            problem: None,
            old: false,
        }
    }
}

impl<T> Load<T> {
    fn invalidate(&mut self) {
        self.here = None;
        self.problem = None;
        self.old = self.loading;
    }

    fn begin(&mut self) -> bool {
        let new = !self.loading;
        self.loading = true;
        new
    }

    /// The same after a change: an answer that is on its way says how it was
    /// before, so it changes nothing and is asked for once more.
    fn renew(&mut self) -> bool {
        self.old = self.loading;
        self.begin()
    }

    /// Whether the answer that came now is an old one. Then the next question
    /// has to go out.
    fn is_old(&mut self) -> bool {
        let old = std::mem::take(&mut self.old);
        self.loading = old;
        old
    }

    /// What was known stays on the screen when a later look fails.
    fn end(&mut self, result: Result<T, String>) {
        self.loading = false;
        match result {
            Ok(here) => {
                self.here = Some(here);
                self.problem = None;
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// Nobody knows anything yet, and an answer is on its way.
    pub fn is_first(&self) -> bool {
        self.here.is_none() && self.problem.is_none()
    }
}

/// Where a list from outside comes from, or why it does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outside {
    #[default]
    Open,
    /// The owner has a request about it in Inbox.
    NeedsYes,
    Unreachable,
}

impl Outside {
    fn read(answer: &Value) -> Self {
        match answer["state"].as_str() {
            Some("ok") => Self::Open,
            Some("needs-yes") => Self::NeedsYes,
            _ => Self::Unreachable,
        }
    }
}

/// The addresses that Home does not allow yet, and what they are for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needed {
    pub text: String,
    pub can_allow: bool,
    /// The items and the channels wait for this and not for a second try.
    pub items: bool,
}

/// The sheet in front of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sheet {
    Paid,
    App(String),
    Offer(String),
    Model(String),
    Shared(String),
    /// An item of this Home, before it is bought, with the terms that the
    /// person looks at.
    Buy {
        mint: String,
        terms: [String; 3],
    },
    Service(String),
    Webspace(String),
    Copy(Box<Copy>),
    /// The hash of a payment that the person sent again in their own wallet.
    Fee {
        deal: String,
        effect: String,
        back: Option<Box<Sheet>>,
    },
    /// The link of an item that this person listed.
    Share(String),
    /// An item with its offers, or what it is.
    Listing {
        listing: Box<Listing>,
        details: bool,
        changed: Option<String>,
    },
}

/// What an answer of Home belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Installed,
    Offers,
    Models,
    /// A look, how many presses on a model there were before it, and its place among the questions.
    Model {
        id: String,
        presses: u64,
        turn: u64,
    },
    Shared,
    Access(u64),
    Prices,
    Mine,
    Items {
        again: bool,
    },
    Channels,
    ChannelAccess(Vec<String>),
    Facts(Vec<String>),
    /// A row in view.
    Watch(String),
    /// A sheet that the person asked for.
    Offers1 {
        asset: String,
        details: bool,
    },
    /// "Open" of an item that nobody could look at yet.
    Look {
        asset: String,
        press: Option<u64>,
    },
    /// A link: what Home was asked, its text, and whether it stands in the
    /// person's own field.
    Link {
        start: Value,
        typed: String,
        own: bool,
    },
    Allow,
    Connect(Option<String>),
    Install {
        id: String,
        update: Option<String>,
    },
    Remove(String),
    RemoveService,
    EndStay,
    AskPublisher(String),
    /// A look at a pass, and which one it is.
    Pass(String, u64),
    BuyPass(String),
    Sales(u64),
    Switch(bool),
    Sell,
    PassChannels,
    Fee {
        deal: String,
        effect: String,
    },
    Copies,
    /// A step with a copy, and what to say when it is done.
    CopyStep(&'static str),
    GetModel(String),
    StopModel(String),
    OpenModel {
        id: String,
        press: Option<u64>,
    },
    AddItem {
        typed: String,
        own: bool,
    },
    BuyHeld(String),
    BuyOffer {
        deal: String,
        asset: String,
        seller: String,
    },
    Copy {
        key: String,
        press: Option<u64>,
        open: bool,
    },
}

impl Want {
    /// The person waits for this answer. Everything else can wait for them.
    pub fn is_pressed(&self) -> bool {
        !matches!(
            self,
            Self::Installed
                | Self::Offers
                | Self::Models
                | Self::Shared
                | Self::Access(_)
                | Self::Copies
                | Self::Prices
                | Self::Mine
                | Self::Items { .. }
                | Self::Channels
                | Self::ChannelAccess(_)
                | Self::Facts(_)
                | Self::Watch(_)
        )
    }
}

/// What the app asks of Home.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The person's yes to the catalog itself.
    Right,
    Catalog {
        want: Want,
        operation: &'static str,
        params: Value,
    },
    OpenApp {
        press: Option<u64>,
        app: String,
        start: Value,
    },
}

/// One purchase that goes on, of an item that this Home holds or of one seller.
#[derive(Clone, Debug)]
pub struct Buying {
    pub seller: String,
    /// None: the person said no in their wallet.
    pub wait: Option<Wait>,
    /// This app asks no more by itself: the wallet has the next word, the time
    /// is over, or another account is in use. A press asks again.
    pub paused: bool,
    /// Home's last answer did not arrive.
    pub lost: bool,
    pub terms: Option<Terms>,
    /// When Home is asked again, and until when this app does so by itself.
    due: Option<u64>,
    until: u64,
    request: Value,
    asking: bool,
    /// The item, its chain and the account that buys, for one of the market.
    of: Option<(String, String, Option<String>)>,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub text: String,
    pub bad: bool,
}

/// The rows of one list, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    pub version: u64,
    pub keys: Vec<String>,
    /// How many there are when this shows only the first ones.
    pub of: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Right {
    #[default]
    Asking,
    Yes,
    No,
}

#[derive(Debug, Default)]
pub struct Market {
    pub now: u64,
    pub hidden: bool,
    pub right: Right,
    pub place: Place,
    /// A phone shows either the places or the chosen one.
    pub in_main: bool,
    /// Keep the field as typed. Only the filter folds case and trims spaces.
    pub search_text: String,
    pub search: String,
    pub sheet: Option<Sheet>,
    pub status: Option<Status>,

    pub apps: Load<Vec<App>>,
    pub unread: usize,
    pub owner: bool,
    pub sales: sale::Sales,
    pub protected: bool,
    pub numbered: bool,
    pub offers: Vec<Offer>,
    /// Whether Home is still looking, or why the list could not be read.
    pub looking: Load<bool>,
    /// An explicit Refresh in Discover is still waiting for a fresh list.
    pub refresh_requested: bool,
    pub services: Vec<Service>,
    pub webspaces: Vec<Webspace>,
    offers_due: u64,
    /// Home's sign for how its lists stood when it told the apps here.
    standing: String,
    pub needed: Option<Needed>,
    access_turn: u64,
    /// Whether the items waited for the owner's yes when Home said so last.
    /// `None` while everything is read anew.
    items_waited: Option<bool>,
    pub allowing: bool,
    pub connecting: bool,
    pub installing: Option<String>,
    pub removing: Option<String>,
    pub removing_service: bool,
    pub ending_stay: bool,
    pub asking_publisher: Option<String>,

    /// Home's last answer about the pass of each paid app. Only that one has a
    /// price to press.
    pub passes: BTreeMap<String, Pass>,
    pass_looks: BTreeMap<String, u64>,
    /// The look that each of these answers came with.
    pass_from: BTreeMap<String, u64>,
    pub presses: BTreeMap<String, (Offer, Press)>,

    pub copies: Load<Copies>,
    copies_due: u64,
    pub copy_busy: bool,
    /// Every copy that was on the screen. Its place here is the key of its row.
    copy_keys: Vec<Copy>,
    pub drafts: BTreeMap<String, Draft>,

    pub models: Load<Vec<Model>>,
    pub models_state: String,
    pub shared: Load<Vec<Shared>>,
    pub unreachable: u64,
    /// A press on a model that Home works on.
    pub model_busy: bool,
    pub model_said: Option<String>,
    model_presses: u64,
    /// Questions about models, counted. The list tells nothing about a model that Home told about since.
    model_turn: u64,
    models_asked: u64,
    model_heard: BTreeMap<String, u64>,
    model_due: Option<u64>,
    model_fails: (u32, u64),
    pub model_lost: bool,
    finishing: Option<(String, u64)>,
    /// A model to show as soon as the list is here.
    wanted_model: Option<String>,

    pub tab: Tab,
    media_stale: bool,
    pub group: Option<Group>,
    pub order: Order,
    pub coins: Vec<Coin>,
    prices_asked: bool,
    pub mine: Load<Vec<Item>>,
    /// What this person bought on the market and Home has no copy of yet.
    bought: Vec<Item>,
    pub mine_cut: bool,
    pub mine_unread: usize,
    pub items: Load<Vec<Item>>,
    pub items_state: Outside,
    items_at: u64,
    /// How old the list was when it came, in milliseconds.
    items_age: u64,
    items_again: Option<u64>,
    items_tried_again: bool,
    pub channels: Load<Vec<Channel>>,
    pub channels_state: Outside,
    pub channel_access: BTreeMap<String, String>,
    pub facts: BTreeMap<String, (String, Option<String>)>,
    facts_asked: BTreeSet<String>,
    facts_loading: bool,
    pub watch: Watch,
    countdown: u64,
    /// Items whose sheet is on its way.
    pub reading: BTreeSet<String>,
    pub link: String,
    pub link_problem: String,
    pub adding: bool,
    /// A link that opened this app, until everything for it is here.
    wanted_link: Option<String>,
    /// The person asked to read Media again, and hears what was found.
    counting: bool,
    pub fee_typed: BTreeMap<String, String>,
    pub fee_said: String,
    pub fee_busy: bool,
    /// By the mint of an item of this Home, or by [`Listing::deal`].
    pub buying: BTreeMap<String, Buying>,
    /// A purchase that Home recorded on terms of its own; `None` names no
    /// seller.
    pub recorded: BTreeMap<String, Option<Terms>>,
    pub copying: BTreeSet<String>,

    versions: u64,
    pub lists: BTreeMap<&'static str, List>,
    /// The rows that Home has in view, by list.
    pub in_view: BTreeMap<&'static str, (u32, u32)>,
    pub asks: VecDeque<Ask>,
}

pub const NOT_FROM_HOME: &str = "Home did not answer. Try again.";

/// Home's question ended without a yes. That is no fault, and Home's words for
/// it are for the app.
fn without_a_yes(problem: &str) -> Option<&'static str> {
    match problem {
        "the person said no" => Some("You said no."),
        "the person did not answer" => Some("Home asked you and got no answer."),
        _ => None,
    }
}
const IN_PROGRESS: &str = "Another purchase of this item is in progress";

mod deals;

mod happenings;
pub use happenings::*;

impl Market {
    /// What an app does when it starts: ask for the right, and wait.
    pub fn new(now: u64) -> Self {
        let mut market = Self {
            now,
            in_main: true,
            ..Self::default()
        };
        market.asks.push_back(Ask::Right);
        market.sort_out();
        market
    }

    pub fn right_answered(&mut self, given: bool) {
        self.right = if given { Right::Yes } else { Right::No };
        if given {
            self.refresh();
        }
    }

    /// The start value: another app can lead to the models, to one of them, or
    /// to a listing whose link somebody passed on.
    pub fn started(&mut self, start: &[u8]) {
        let Ok(start) = serde_json::from_slice::<Value>(start) else {
            return;
        };
        let Some(fields) = start.as_object() else {
            return;
        };
        let link = fields.get("listing_uri").and_then(Value::as_str);
        if let Some(link) = link.filter(|link| fields.len() == 1 && link.len() <= 2_048) {
            self.wanted_link = Some(link.into());
            self.follow_wanted_link();
            self.sort_out();
            return;
        }
        let place = fields
            .get("category")
            .and_then(Value::as_str)
            .and_then(Place::named);
        match (
            place,
            fields.len(),
            fields.get("model_cid").and_then(Value::as_str),
        ) {
            (Some(Place::Models), 1, _) => self.go(Place::Models),
            (Some(Place::Models), 2, Some(model)) if media::is_content(model) => {
                self.go(Place::Models);
                self.wanted_model = Some(model.into());
                self.show_wanted_model();
            }
            _ => {}
        }
        self.sort_out();
    }

    fn say(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            text: text.into(),
            bad: false,
        });
    }

    fn complain(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            text: text.into(),
            bad: true,
        });
    }

    /// What Home asked the person about did not happen. `so` says what that
    /// means when they did not want it.
    fn did_not_happen(&mut self, problem: &str, so: &str) {
        match without_a_yes(problem) {
            Some(why) => self.say(format!("{why} {so}")),
            None => self.complain(problem),
        }
    }

    fn ask(&mut self, want: Want, operation: &'static str, params: Value) {
        self.asks.push_back(Ask::Catalog {
            want,
            operation,
            params,
        });
    }

    /// The same, before everything that no person waits for.
    fn ask_first(&mut self, want: Want, operation: &'static str, params: Value) {
        self.asks.push_front(Ask::Catalog {
            want,
            operation,
            params,
        });
    }

    fn open_app(&mut self, press: Option<u64>, app: &str, start: Value) {
        self.asks.push_front(Ask::OpenApp {
            press,
            app: app.into(),
            start,
        });
    }

    // -- looking ---------------------------------------------------------

    /// Always after something that may have changed them, so an answer that is
    /// on its way is an old one.
    fn look_installed(&mut self) {
        if self.apps.renew() {
            self.ask(Want::Installed, "installed", json!({}));
        }
    }

    fn look_offers(&mut self) {
        self.offers_due = self.now + LOOK_FOR_APPS;
        if self.looking.renew() {
            self.ask(Want::Offers, "offers", json!({}));
        }
    }

    fn look_models(&mut self) {
        if self.models.renew() {
            self.ask_models();
        }
    }

    fn ask_models(&mut self) {
        self.model_turn += 1;
        self.models_asked = self.model_turn;
        self.ask(Want::Models, "models", json!({}));
    }

    fn look_shared(&mut self) {
        if self.shared.begin() {
            self.ask(Want::Shared, "shared-models", json!({}));
        }
    }

    /// Only the answer to the last look says what Home still needs.
    fn look_access(&mut self) {
        self.access_turn += 1;
        self.ask(Want::Access(self.access_turn), "access", json!({}));
    }

    fn look_copies(&mut self) {
        self.copies_due = self.now + copies::LOOK_AGAIN;
        if !self.copy_busy && self.copies.begin() {
            self.ask(Want::Copies, "copies", json!({}));
        }
    }

    fn look_mine(&mut self) {
        if self.mine.renew() {
            self.ask(Want::Mine, "mine", json!({}));
        }
    }

    /// `kept` when nobody asked for a new list: Home may give the one that it
    /// read in the last five minutes, and need not ask the market.
    fn look_items(&mut self, again: bool, kept: bool) {
        self.items_again = None;
        if self.items.renew() {
            self.ask(Want::Items { again }, "items", json!({"kept": kept}));
        }
    }

    fn look_channels(&mut self) {
        if self.channels.begin() {
            self.ask(Want::Channels, "channels", json!({}));
        }
    }

    /// Everything that the page shows, read again.
    pub fn refresh(&mut self) {
        self.look_installed();
        self.look_offers();
        self.look_models();
        self.look_access();
        if self.shared.here.is_some() || self.place == Place::Models {
            self.look_shared();
        }
        if self.protected && self.place == Place::Media && !self.hidden {
            self.refresh_media();
        } else if self.protected {
            self.media_stale = true;
        }
        if self.place == Place::Copies {
            self.look_copies();
        }
        if let Some(Sheet::Offer(id)) = self.sheet.clone() {
            self.look_at_pass(&id);
        }
        if let Some(Sheet::Model(id)) = &self.sheet {
            self.look_at_model(id.clone());
        }
    }

    /// The owner may have removed the index. Both outside lists go, also the
    /// other tab's, and this Home's own listings stay.
    fn outside_changed(&mut self) {
        self.items.invalidate();
        self.channels.invalidate();
        self.items_again = None;
        self.items_waited = None;
        self.refresh();
    }

    fn look_prices(&mut self) {
        self.prices_asked = true;
        self.ask(Want::Prices, "prices", json!({}));
    }

    fn refresh_media(&mut self) {
        self.media_stale = false;
        self.look_prices();
        self.watch.forget(None);
        self.channel_access.clear();
        self.look_mine();
        match self.tab {
            Tab::Shops => self.look_channels(),
            _ => self.look_items(false, false),
        }
    }

    /// What the person looks at now, asked for the first time or when it is
    /// old. A place that nobody opens asks for nothing.
    fn look_here(&mut self) {
        if self.right != Right::Yes {
            return;
        }
        if self.place == Place::Models && self.shared.is_first() {
            self.look_shared();
        }
        if self.place == Place::Copies && self.copies.is_first() {
            self.look_copies();
        }
        if self.place != Place::Media || self.hidden {
            return;
        }
        if self.protected && self.media_stale {
            self.refresh_media();
            return;
        }
        // A price cannot be read without the coin it is in.
        if !self.prices_asked {
            self.look_prices();
        }
        if self.mine.is_first() && !self.mine.loading {
            self.look_mine();
        }
        let age = self.now.saturating_sub(self.items_at) + self.items_age;
        let old = age >= MARKET_GOOD_FOR;
        let waits = self.items.loading || self.items_again.is_some();
        match self.tab {
            Tab::Explore if waits => {}
            Tab::Explore if self.items.is_first() => self.look_items(true, true),
            Tab::Explore if old => self.look_items(false, false),
            Tab::Shops if self.channels.is_first() => self.look_channels(),
            _ => {}
        }
    }

    // -- time ------------------------------------------------------------

    /// Each check shares the deadline of the press that started the purchase.
    pub fn purchase_until(&self, want: &Want) -> Option<u64> {
        match want {
            Want::BuyHeld(key) | Want::BuyOffer { deal: key, .. } => {
                Some(self.buying.get(key)?.until)
            }
            Want::BuyPass(id) => Some(self.presses.get(id)?.1.until),
            _ => None,
        }
    }

    /// When this app has something to do next by itself.
    pub fn next_due(&self) -> Option<u64> {
        if self.right != Right::Yes {
            return None;
        }
        let buying = self.buying.values().filter_map(|buying| buying.due);
        let passes = self.presses.values().filter_map(|(_, press)| press.due);
        // What a person has paid for goes on while nobody looks.
        let always = buying.chain(passes).chain(self.sales.due).min();
        let shown = (!self.hidden).then(|| {
            let media = self.place == Place::Media && self.tab != Tab::Shops;
            [
                (!self.looking.loading && self.installing.is_none()).then_some(self.offers_due),
                self.model_due,
                (self.place == Place::Copies && !self.copies.loading && !self.copy_busy)
                    .then_some(self.copies_due),
                self.items_again,
                media.then(|| self.watch.next()).flatten(),
                (media && self.watch.counts_down()).then_some(self.countdown),
            ]
        });
        let shown = shown.into_iter().flatten().flatten();
        shown.chain(always).min()
    }

    /// Does what is due.
    pub fn tick(&mut self, now: u64) {
        self.now = now;
        if self.right != Right::Yes {
            return;
        }
        self.poll_sale();
        let due: Vec<_> = self
            .buying
            .iter()
            .filter(|(_, buying)| buying.due.is_some_and(|due| due <= now))
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            self.ask_about_purchase(&key);
        }
        let due: Vec<_> = self
            .presses
            .iter()
            .filter(|(_, (_, press))| press.due.is_some_and(|due| due <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.ask_about_pass(&id);
        }
        if self.hidden {
            return;
        }
        if self.offers_due <= now && !self.looking.loading && self.installing.is_none() {
            self.look_offers();
        }
        if self.model_due.is_some_and(|due| due <= now) {
            self.model_due = None;
            if let Some(Sheet::Model(id)) = &self.sheet {
                self.look_at_model(id.clone());
            }
        }
        if self.place == Place::Copies && self.copies_due <= now && !self.copies.loading {
            self.look_copies();
        }
        if self.items_again.is_some_and(|due| due <= now) {
            self.look_items(false, true);
        }
        if self.countdown <= now {
            self.countdown = now + COUNTDOWN;
        }
        self.watch_rows();
    }

    /// Asks about the items in view: titles and covers, and what the chain
    /// says about those that this Home does not hold.
    fn watch_rows(&mut self) {
        if self.place != Place::Media || self.hidden || self.right != Right::Yes {
            self.watch.show([]);
            return;
        }
        if self.tab == Tab::Shops {
            self.watch.show([]);
            return;
        }
        let mut shown = Vec::new();
        let mut facts = Vec::new();
        for (list, (first, count)) in &self.in_view {
            let Some(list) = self.lists.get(list) else {
                continue;
            };
            let keys = list.keys.iter().skip(*first as usize).take(*count as usize);
            for item in keys.filter_map(|key| self.item(key)) {
                // A copy that this person may open has nothing to ask about.
                if item.mint.is_none() || item.access == Access::Available {
                    shown.push(item.asset());
                }
                let unknown = item.metadata.as_ref();
                facts.extend(
                    unknown
                        .filter(|cid| !self.facts_asked.contains(*cid))
                        .cloned(),
                );
            }
        }
        self.watch.show(shown);
        for asset in self.watch.take(self.now) {
            let (ledger, token) = asset.split_once('|').unwrap_or_default();
            let start = json!({"item": {"ledger": ledger, "token_id": token}});
            let params = json!({"start": start, "card_access": true});
            self.ask(Want::Watch(asset.clone()), "item", params);
        }
        facts.sort_unstable();
        facts.dedup();
        facts.truncate(FACTS_AT_ONCE);
        if !facts.is_empty() && !self.facts_loading {
            self.facts_loading = true;
            self.facts_asked.extend(facts.iter().cloned());
            self.ask(Want::Facts(facts.clone()), "facts", json!({"ids": facts}));
        }
    }

    // -- what is there ---------------------------------------------------

    pub fn app(&self, id: &str) -> Option<&App> {
        self.apps.here.iter().flatten().find(|app| app.id == id)
    }

    pub fn offer(&self, id: &str) -> Option<&Offer> {
        self.offers.iter().find(|offer| offer.id == id)
    }

    /// The offer that a sheet is about. One whose pass was being bought stays
    /// readable with the end of that, also when its publisher takes it back.
    pub fn offer_shown(&self, id: &str) -> Option<&Offer> {
        let bought = || Some(&self.presses.get(id)?.0);
        self.offer(id).or_else(bought)
    }

    pub fn service(&self, id: &str) -> Option<&Service> {
        self.services.iter().find(|service| service.id == id)
    }

    pub fn webspace(&self, id: &str) -> Option<&Webspace> {
        self.webspaces.iter().find(|space| space.id == id)
    }

    /// The copy of a row, as it is now.
    pub fn copy_at(&self, key: &str) -> Option<&Copy> {
        let place: usize = key.strip_prefix("copy-")?.parse().ok()?;
        self.copies.here.as_ref()?.now(self.copy_keys.get(place)?)
    }

    pub fn copy_key(&self, copy: &Copy) -> String {
        let known = |old: &&Copy| old.is(copy);
        let place = self.copy_keys.iter().position(|old| known(&old));
        format!("copy-{}", place.unwrap_or(self.copy_keys.len()))
    }

    /// Numbered copies are a trial that the owner switches on. Without it such
    /// an app is like any other whose pass this Home cannot check.
    pub fn has_copies(&self, offer: &Offer) -> bool {
        self.numbered && offer.numbered
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models
            .here
            .iter()
            .flatten()
            .find(|model| model.id == id)
    }

    pub fn shared_model(&self, key: &str) -> Option<&Shared> {
        self.shared
            .here
            .iter()
            .flatten()
            .find(|shared| shared_key(shared) == key)
    }

    pub fn channel(&self, id: &str) -> Option<&Channel> {
        self.channels
            .here
            .iter()
            .flatten()
            .find(|channel| channel.id == id)
    }

    /// An item by the key of its row. What this Home holds comes first: it
    /// knows a purchase that goes on, and the app that opens the item. A
    /// purchase without a copy comes last: the market knows more of the item.
    pub fn item(&self, key: &str) -> Option<&Item> {
        let held = self.mine.here.iter().flatten();
        held.chain(self.items.here.iter().flatten())
            .chain(&self.bought)
            .find(|item| item.is(key))
    }

    pub fn title(&self, item: &Item) -> String {
        let facts = item.metadata.as_ref().and_then(|cid| self.facts.get(cid));
        let title = facts
            .map(|(title, _)| title.clone())
            .filter(|title| !title.is_empty());
        title.unwrap_or_else(|| item.name.clone())
    }

    pub fn cover(&self, item: &Item) -> Option<String> {
        self.facts.get(item.metadata.as_ref()?)?.1.clone()
    }

    pub fn installed_count(&self) -> usize {
        self.apps
            .here
            .iter()
            .flatten()
            .filter(|app| app.installed)
            .count()
    }

    /// What the tab is about: the market with this Home's own items in it, or
    /// what this person listed.
    fn shelf_items(&self) -> Vec<&Item> {
        let held = self.mine.here.iter().flatten();
        if self.tab == Tab::Mine {
            return held.filter(|item| item.access == Access::Creator).collect();
        }
        let away = self.items.here.is_none();
        let mut items: Vec<_> = held
            .filter(|item| !away || item.access != Access::Creator)
            .collect();
        let mints: BTreeSet<_> = items
            .iter()
            .filter_map(|item| item.mint.as_deref())
            .collect();
        let others = self.items.here.iter().flatten();
        let new = |item: &&Item| {
            item.mint
                .as_deref()
                .is_none_or(|mint| !mints.contains(mint))
        };
        let others: Vec<_> = others.filter(new).collect();
        items.extend(others);
        // What was paid for is in sight also where no other row has it.
        let shown: BTreeSet<_> = items.iter().map(|item| item.asset()).collect();
        let bought = self.bought.iter();
        items.extend(bought.filter(|item| !shown.contains(&item.asset())));
        items
    }

    fn item_matches(&self, item: &Item) -> bool {
        if self.search.is_empty() {
            return true;
        }
        let price = words::price(&item.price, &item.coin, &self.coins);
        let access = match item.access {
            Access::Available => "available",
            Access::Creator => "creator",
            Access::Purchased => "purchased",
        };
        let title = self.title(item);
        let price = format!("price {} {}", price.short, price.full);
        let quantity = format!("quantity {}", item.quantity);
        let words = [
            title.as_str(),
            &item.name,
            &item.mime,
            &item.codecs,
            &quantity,
            &price,
            &item.coin,
            access,
        ];
        store::found(&self.search, &words)
    }

    /// How many items of each kind the tab has, for its filter.
    pub fn group_counts(&self) -> BTreeMap<Group, usize> {
        let mut counts = BTreeMap::new();
        for item in self
            .shelf_items()
            .into_iter()
            .filter(|item| self.item_matches(item))
        {
            *counts.entry(item.group()).or_insert(0) += 1;
        }
        counts
    }

    fn sorted_items(&self) -> Vec<&Item> {
        let items = self.shelf_items().into_iter();
        let mut items: Vec<_> = items.filter(|item| self.item_matches(item)).collect();
        match self.order {
            Order::Newest => items.sort_by_key(|item| std::cmp::Reverse(item.published_at)),
            Order::Cheapest => items.sort_by(|a, b| price_sort(&a.price, &b.price, false)),
            Order::Dearest => items.sort_by(|a, b| price_sort(&a.price, &b.price, true)),
            Order::Title => items.sort_by_cached_key(|item| self.title(item).to_lowercase()),
        }
        items
    }

    /// The lists of the place that is open, in order. A list with the same
    /// rows as before keeps its version, so Home keeps what it drew.
    pub fn sort_out(&mut self) {
        let mut lists: BTreeMap<&'static str, (Vec<String>, usize)> = BTreeMap::new();
        let search = self.search.clone();
        let apps = |keep: &dyn Fn(&App) -> bool| {
            let mut apps: Vec<_> = self
                .apps
                .here
                .iter()
                .flatten()
                .filter(|app| keep(app) && app.has(&search))
                .collect();
            apps.sort_by_cached_key(|app| (app.kind, app.name.to_lowercase()));
            apps.into_iter()
                .map(|app| app.id.clone())
                .collect::<Vec<_>>()
        };
        let offers = || {
            let offers = self.offers.iter();
            let offers =
                offers.filter(|offer| offer.state != store::OfferState::Here && offer.has(&search));
            offers.map(|offer| offer.id.clone()).collect::<Vec<_>>()
        };
        let models = || {
            let models = self
                .models
                .here
                .iter()
                .flatten()
                .filter(|model| model.has(&search));
            let mut models: Vec<_> = models.collect();
            models.sort_by_cached_key(|model| model.name.to_lowercase());
            models
                .into_iter()
                .map(|model| model.id.clone())
                .collect::<Vec<_>>()
        };
        let services = || {
            let services = self.services.iter().filter(|service| service.has(&search));
            services
                .map(|service| service.id.clone())
                .collect::<Vec<_>>()
        };
        let webspaces = || {
            let spaces = self.webspaces.iter().filter(|space| space.has(&search));
            spaces.map(|space| space.id.clone()).collect::<Vec<_>>()
        };
        let mut add = |id: &'static str, mut keys: Vec<String>, most: usize| {
            let of = keys.len();
            keys.truncate(most);
            lists.insert(id, (keys, of));
        };
        let all = usize::MAX;
        match self.place {
            Place::Discover => {
                add("installed", apps(&|app| app.installed), SHELF);
                add("services", services(), all);
                add("webspaces", webspaces(), all);
                add("published", offers(), all);
                add("apps", apps(&|app| app.kind == Kind::App), SHELF);
                add("viewers", apps(&|app| app.kind == Kind::Viewer), SHELF);
                add("models", models(), SHELF);
                add("content", apps(&|app| app.kind == Kind::Content), SHELF);
            }
            Place::Installed => {
                add("installed", apps(&|app| app.installed), all);
                add("services", services(), all);
                add("webspaces", webspaces(), all);
            }
            Place::Copies => {
                let copies = self.copies.here.iter().flat_map(|copies| &copies.all);
                let copies = copies.filter(|copy| store::found(&search, &[&copy.title]));
                let copies: Vec<_> = copies.collect();
                for list in ["for-you", "yours", "borrowed", "for-sale"] {
                    let here = copies.iter().filter(|copy| copy.list() == list);
                    add(list, here.map(|copy| self.copy_key(copy)).collect(), all);
                }
            }
            // The market comes later, or did not come. Alone on the shelves of
            // the market, what this Home holds would look like all there is.
            Place::Media if self.tab == Tab::Explore && self.items.here.is_none() => {
                let items = self.sorted_items();
                let wanted = |item: &&&Item| self.group.is_none_or(|group| item.group() == group);
                let items = items.iter().filter(wanted);
                add("local", items.map(|item| item.key()).collect(), all);
            }
            Place::Models => {
                add("models", models(), all);
                let shared = self.shared.here.iter().flatten();
                let shared = shared.filter(|shared| shared.has(&search));
                add("shared", shared.map(shared_key).collect(), all);
            }
            Place::Media if self.tab == Tab::Shops => {
                let channels = self.channels.here.iter().flatten().filter(|channel| {
                    let kinds = channel.kinds.join(" ");
                    store::found(
                        &search,
                        &[&channel.name, &channel.about, &kinds, &channel.id],
                    )
                });
                add(
                    "channels",
                    channels.map(|channel| channel.id.clone()).collect(),
                    all,
                );
            }
            Place::Media => {
                let items = self.sorted_items();
                for group in Group::ALL {
                    let open = self.group == Some(group);
                    if self.group.is_none() || open {
                        let items = items.iter().filter(|item| item.group() == group);
                        let most = if open { all } else { SHELF };
                        add(group.id(), items.map(|item| item.key()).collect(), most);
                    }
                }
            }
            place => {
                if let Some(kind) = place.kind() {
                    add(place.id(), apps(&|app| app.kind == kind), all);
                }
            }
        }
        let mut before = std::mem::take(&mut self.lists);
        for (id, (keys, of)) in lists {
            let old = before.remove(id).filter(|old| old.keys == keys);
            // Versions only grow, also for a list that was away in between.
            let version = old.map_or_else(
                || {
                    self.versions += 1;
                    self.versions
                },
                |old| old.version,
            );
            self.lists.insert(id, List { version, keys, of });
        }
        let lists = &self.lists;
        self.in_view.retain(|id, _| lists.contains_key(id));
    }
}
