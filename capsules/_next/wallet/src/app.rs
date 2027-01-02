//! What Wallet knows, and what each thing a person does changes in it.
//!
//! Home keeps the addresses, the keys and the requests. Wallet shows them and
//! passes on what the person asks for. It never holds a key, and whatever it
//! asks Home to sign, Home shows once more, whole, in its own question.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;

use elastos_frame_rules::v3::{
    Ending, Event, FormValue, Happening, Refused, RowsPart, Tone, Value as Filled, Why,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::asked::Way;
use crate::data::{
    self, Address, Balance, Balances, Book, Line, Method, Needs, Request, Requests, Review,
    WALLETCONNECT,
};
use crate::lists::{List, Lists};
use crate::qr;
use crate::text::{self, chain, is_evm, short, Currency, Prices, BITCOIN};

/// The calls Wallet makes. Each goes to Home, which checks it again.
pub trait Home {
    /// A short call to the service `wallet`.
    fn ask(
        &mut self,
        operation: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, Refused>>;
    /// One that takes time: the chain has to answer, or the person.
    fn start(
        &mut self,
        operation: &str,
        params: Value,
    ) -> impl Future<Output = Result<u64, Refused>>;
    fn brought(&mut self, task: u64) -> impl Future<Output = Result<Value, Refused>>;
    fn put_rows(&mut self, part: RowsPart) -> impl Future<Output = Result<(), Refused>>;
    fn put_picture(
        &mut self,
        name: &str,
        png: Vec<u8>,
    ) -> impl Future<Output = Result<(), Refused>>;
    fn copy(&mut self, press: Option<u64>, text: &str)
        -> impl Future<Output = Result<(), Refused>>;
    fn open_app(
        &mut self,
        press: Option<u64>,
        app: &str,
        start: Value,
    ) -> impl Future<Output = Result<(), Refused>>;
    fn badge(&mut self, count: u32) -> impl Future<Output = Result<(), Refused>>;
    fn now_ms(&self) -> u64;
}

/// The balances asked for in one call.
const BATCH: usize = 32;
/// Balance calls on their way at once. Home allows eight tasks, and a payment
/// or an answer always finds room among them.
const BATCHES_AT_ONCE: usize = 3;
const PAGE: u32 = 200;
const PENDING_PAYMENT: &str = "Transaction pending";
/// When the balances are read again after a payment, in milliseconds.
const AFTER_A_PAYMENT: [u64; 3] = [2_500, 7_000, 15_000];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Wallet,
    Activity,
    Signers,
    Settings,
}

impl Tab {
    pub const ALL: [Self; 4] = [Self::Wallet, Self::Activity, Self::Signers, Self::Settings];

    pub fn id(self) -> &'static str {
        match self {
            Self::Wallet => "page.wallet",
            Self::Activity => "page.activity",
            Self::Signers => "page.signers",
            Self::Settings => "page.settings",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Evm,
    Bitcoin,
}

/// Why a choice between the chains of one address is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Default,
    Key,
}

/// What is wrong with a payment as it is written, and where.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Problem {
    #[default]
    None,
    Amount(String),
    To(String),
    /// Home prepared nothing. What was typed still stands there.
    Payment(String),
}

/// What stands in front of the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Sheet {
    #[default]
    None,
    Create {
        kind: Option<Kind>,
        name: String,
    },
    Rename {
        key: String,
        name: String,
    },
    Delete {
        key: String,
    },
    /// One line of "Wallets & signers".
    Remove {
        key: String,
        account_id: String,
        name: String,
        about: String,
        built_in: bool,
    },
    Records {
        key: String,
        why: Choice,
    },
    Receive {
        key: String,
        picture: Option<String>,
        problem: String,
    },
    SendFrom,
    SendAsset {
        key: String,
    },
    SendForm {
        key: String,
        chain: String,
        to: String,
        amount: String,
        problem: Problem,
    },
    /// One line of Activity with all that Home knows of it.
    Past(Box<Request>),
    /// Whether this payment surely was not sent, which only the person knows.
    NotSent(Box<Request>),
    Info {
        title: String,
        text: String,
    },
}

impl Sheet {
    /// The address that this page was opened for.
    fn key(&self) -> Option<&str> {
        match self {
            Self::Rename { key, .. }
            | Self::Delete { key }
            | Self::Remove { key, .. }
            | Self::Records { key, .. }
            | Self::Receive { key, .. }
            | Self::SendAsset { key }
            | Self::SendForm { key, .. } => Some(key),
            _ => None,
        }
    }

    /// How the person comes back to it, when its address has changed.
    fn again(&self) -> &'static str {
        match self {
            Self::Receive { .. } => "Open Receive again.",
            Self::SendAsset { .. } | Self::SendForm { .. } => "Open Send again.",
            _ => "Look at them, then choose again.",
        }
    }
}

/// Something that has to be read. It stands over everything else until the
/// person closes it, and a second one stands beside the first.
#[derive(Clone, Debug, PartialEq)]
pub struct Told {
    pub title: String,
    pub text: String,
    pub hash: String,
    pub lead: Lead,
}

/// What Home found when it looked for one payment on its chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Asking,
    /// The address has made no payment with this number or a later one.
    Nothing,
    /// It has, and that can be this payment or another.
    Something,
    Failed,
}

/// Where the person can go on from here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lead {
    #[default]
    Nowhere,
    Activity,
    /// System, where the Recovery Kit is made.
    Kit,
}

/// A payment as the person wrote it. Home prepares exactly this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Payment {
    pub key: String,
    pub account_id: String,
    pub chain: String,
    pub to: String,
    pub amount: String,
}

impl Payment {
    fn params(&self) -> Value {
        json!({
            "id": self.account_id,
            "chain_namespace": self.chain,
            "to": self.to,
            "amount": self.amount,
        })
    }
}

/// The whole window shows one thing that the person says yes or no to.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    Asked(Box<Request>),
    Paying(Box<Payment>, Prepared),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Prepared {
    Waits,
    Shown {
        address: String,
        review: Review,
        review_hash: String,
        /// The amount, and the most that the fee takes when all of it is known,
        /// in the smallest unit of the coin.
        units: Option<u128>,
        fee: Option<u128>,
    },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Job {
    Balances(Vec<(String, String)>),
    Prices,
    Create {
        run: u64,
        label: String,
    },
    Code {
        run: u64,
    },
    Look {
        id: String,
    },
    NotSent {
        run: u64,
    },
    Prepare {
        run: u64,
    },
    Send {
        payment: Payment,
    },
    Approve {
        request: Box<Request>,
        press: Option<u64>,
    },
    HandOver {
        request: Box<Request>,
    },
    Connect {
        before: BTreeSet<String>,
    },
    Remove(Removal),
    ShowKey,
    ImportKey,
    Allow,
}

impl Job {
    /// Whether Home puts its own question in front of the person for this.
    fn asks(&self) -> bool {
        matches!(
            self,
            Self::Send { .. }
                | Self::Approve { .. }
                | Self::HandOver { .. }
                | Self::Connect { .. }
                | Self::Remove(_)
                | Self::ShowKey
                | Self::ImportKey
                | Self::Allow
        )
    }

    /// The page that waits for this.
    fn run(&self) -> Option<u64> {
        match self {
            Self::Create { run, .. } | Self::NotSent { run } => Some(*run),
            _ => None,
        }
    }
}

/// Records that go one after the other, each with its own yes.
#[derive(Clone, Debug, PartialEq)]
struct Removal {
    name: String,
    left: VecDeque<String>,
    gone: usize,
    of: usize,
    verb: &'static str,
}

/// What the person decided here. A list that Home read before that does not
/// show the request as waiting again.
#[derive(Clone, Debug, PartialEq)]
struct Decided {
    status: &'static str,
    put_away: bool,
}

#[derive(Default)]
pub struct Wallet {
    pub book: Book,
    /// Whether Home has answered once.
    pub known: bool,
    pub trouble: String,
    /// Home could not read the addresses just now. The ones here are from before.
    pub unread: bool,
    /// The same for the requests.
    pub requests_unread: bool,
    pub balances: Balances,
    /// The balances here that Home could not read again.
    pub old: BTreeSet<(String, String)>,
    /// A VPN app makes up addresses, so Home reaches no chain.
    pub made_up: bool,
    pub balances_read: bool,
    pub prices: Prices,
    pub prices_old: bool,
    pub prices_none: bool,
    pub all: Vec<Address>,
    pub lines: Vec<Line>,
    pub needs: Option<Needs>,
    pub waiting: Vec<Request>,
    pub total: u32,
    pub selected: String,
    pub tab: Tab,
    pub connector: Option<Method>,
    pub sheet: Sheet,
    /// What the address of that page was when it was opened.
    front: Option<(String, Vec<(String, String)>)>,
    pub told: Vec<Told>,
    pub seen_on_chain: HashMap<String, Seen>,
    pub look: Option<Look>,
    /// The app that asked last and waits behind Wallet: its name, and its title.
    pub asker: Option<(String, String)>,
    /// A wallet of this browser did not connect. One on a phone may.
    pub phone: bool,
    pub browser: crate::browser::Ending,
    /// The time when Wallet last heard something, in milliseconds.
    pub now: u64,
    /// The field that the person writes in next.
    pub focus: Option<&'static str>,
    /// The row that has just come, or that the person was sent to.
    pub arrived: Option<(List, String, u64)>,
    pub said: (String, Tone),
    pub lists: Lists,
    pub hidden: bool,
    pub currency: Currency,
    pages: BTreeMap<u32, Vec<Request>>,
    decided: HashMap<String, Decided>,
    tasks: BTreeMap<u64, Job>,
    batches: VecDeque<Vec<(String, String)>>,
    /// Counts what stands in front. A late answer to a sheet that was closed
    /// changes nothing.
    run: u64,
    /// Something changed while the balances were on their way.
    again: bool,
    /// The person looks at this window. Home may load it out of sight.
    seen: bool,
    /// The person marked this address with a press on its row. Opening the
    /// marked row keeps it; opening it once more lets it go.
    marked: bool,
    /// Home saves each choice separately.
    hidden_unsaved: bool,
    currency_unsaved: bool,
    due: BTreeSet<u64>,
    /// What this window was opened for.
    wish: Option<Value>,
}

fn read<T: DeserializeOwned>(answer: Value) -> Result<T, Refused> {
    serde_json::from_value(answer).map_err(|_| {
        Refused::new(
            Why::Internal,
            "Home gave an answer that Wallet cannot read.",
        )
    })
}

/// The whole wallet. One answer holds only so many addresses, and the next one
/// goes on after the last.
async fn read_book<H: Home>(home: &mut H) -> Result<Book, Refused> {
    let mut book: Book = home.ask("read", json!({})).await.and_then(read)?;
    while let (true, Some(last)) = (book.more, book.accounts.last()) {
        let after = json!({"after": last.account_id});
        let part: Book = home.ask("read", after).await.and_then(read)?;
        (book.ready, book.note, book.more) = (part.ready, part.note, part.more);
        book.accounts.extend(part.accounts);
    }
    Ok(book)
}

/// Whether Home may have done it all the same.
fn nobody_knows(why: Why) -> bool {
    matches!(why, Why::Timeout | Why::Internal)
}

const KIT: &str =
    "Without a new kit, you can lose the address and its money if the computer that runs Home breaks. \
Open This Home and download the kit now.";

const CHANGED: &str = "This changed just now, and nothing was done. Look at it again.";
const FIRST_THIS: &str =
    "Finish this first, or close it. Then Wallet opens what you were sent here for.";

mod decisions;
pub use decisions::*;

impl Wallet {
    // -- what the screens ask --

    pub fn address(&self, key: &str) -> Option<&Address> {
        self.all.iter().find(|address| address.key == key)
    }

    pub fn shown(&self) -> Option<&Address> {
        data::shown(&self.all, &self.book, &self.selected)
    }

    pub fn sendable(&self) -> impl Iterator<Item = &Address> {
        self.all
            .iter()
            .filter(|address| address.cannot_send().is_none())
    }

    /// Whether Home puts its own question in front of the person now.
    pub fn home_asks(&self) -> bool {
        self.tasks.values().any(Job::asks)
    }

    /// Whether the page in front waits for Home. Nothing in it is sent twice.
    pub fn working(&self) -> bool {
        self.tasks.values().any(|job| job.run() == Some(self.run))
    }

    /// The payment that Home asks about or sends now.
    pub fn sending(&self) -> Option<&Payment> {
        self.tasks.values().find_map(|job| match job {
            Job::Send { payment } => Some(payment),
            _ => None,
        })
    }

    /// Whether something stands in front that a person has begun. Nothing takes
    /// it away but the person.
    pub fn busy(&self) -> bool {
        self.sheet != Sheet::None || matches!(self.look, Some(Look::Paying(..))) || self.home_asks()
    }

    /// Why the address on the card does not pay, with the one that does. `None`
    /// when it is the one that pays.
    pub fn not_this_one(&self, payer: Option<&Address>) -> Option<String> {
        let shown = self.shown()?;
        if payer.is_some_and(|payer| payer.key == shown.key) {
            return None;
        }
        let name = &shown.name;
        let why = match shown.cannot_send() {
            Some(why) => format!("{name} cannot pay here. {why}"),
            None if shown.holds_coins() => return None,
            None if shown.incomplete() => {
                format!("Home could not check the balance of {name}.")
            }
            None => format!("{name} has no ELA or ETH."),
        };
        Some(match payer {
            Some(payer) => format!("{why} You pay from {}.", payer.name),
            None => why,
        })
    }

    /// About how much that is worth in dollars. An old price says nothing here:
    /// the exact amounts stand alone then.
    pub fn worth(&self, namespace: &str, units: Option<u128>) -> Option<String> {
        let chain = chain(namespace)?;
        let price = self.prices.get(chain.coin).filter(|_| !self.prices_old)?;
        let usd = text::coins(units?, chain.decimals) * price.usd;
        if !usd.is_finite() || usd <= 0.0 {
            return None;
        }
        if usd < 0.01 {
            return Some("less than $0.01".into());
        }
        let money = text::money(usd, Currency::Usd, &self.prices);
        Some(format!("about {money}"))
    }

    pub fn page_of_requests(&self, at: u32) -> Option<&Request> {
        self.pages.get(&(at / PAGE))?.get((at % PAGE) as usize)
    }

    fn say(&mut self, text: impl Into<String>, tone: Tone) {
        self.said = (text::cut(&text.into(), 1_000), tone);
    }

    fn open(&mut self, sheet: Sheet) {
        self.run += 1;
        let keys = |key: &str| self.address(key).map(Address::keys);
        self.front = sheet
            .key()
            .and_then(|key| Some((key.to_string(), keys(key)?)));
        // A page for an address that is gone would stand in front unseen.
        if self.front.is_none() && sheet.key().is_some() {
            return self.gone(sheet.again());
        }
        self.focus = match &sheet {
            Sheet::Create { kind: Some(_), .. } | Sheet::Rename { .. } => Some("name"),
            Sheet::SendForm { .. } => Some("send.amount"),
            _ => None,
        };
        self.sheet = sheet;
    }

    /// Something that the person has to read and close.
    fn tell(&mut self, title: &str, text: impl Into<String>, hash: &str, lead: Lead) {
        let told = Told {
            title: title.into(),
            text: text.into(),
            hash: hash.into(),
            lead,
        };
        if !self.told.contains(&told) {
            self.told.push(told);
        }
    }

    /// A page stays only as long as its address is what it was: another window
    /// can have deleted it, or another key can have come to the same address.
    /// What Home is doing for a page goes on, and says what became of it.
    fn check_front(&mut self) {
        if self.working() || self.home_asks() {
            return;
        }
        if !self.front_changed() {
            return;
        }
        let paying = matches!(self.look, Some(Look::Paying(..)));
        let again = if paying {
            "Open Send again."
        } else {
            self.sheet.again()
        };
        self.look = self.look.take().filter(|_| !paying);
        self.gone(again);
    }

    /// Whether the address of the page in front is not what it was.
    fn front_changed(&self) -> bool {
        let Some((key, before)) = &self.front else {
            return false;
        };
        let paying = matches!(self.look, Some(Look::Paying(..)));
        let open = paying || self.sheet.key().is_some();
        open && self.address(key).map(Address::keys).as_ref() != Some(before)
    }

    fn gone(&mut self, again: &str) {
        self.close();
        self.say(
            format!("The addresses in Wallet have changed. {again}"),
            Tone::Warning,
        );
    }

    fn close(&mut self) {
        self.open(Sheet::None);
    }

    fn info(&mut self, title: &str, text: impl Into<String>) {
        let (title, text) = (title.into(), text.into());
        self.open(Sheet::Info { title, text });
    }

    // -- Home tells --

    /// The first message, and every later one: what this window is for.
    pub async fn on_message<H: Home>(&mut self, start: Value, home: &mut H) {
        // An ordinary start asks for nothing.
        let names = ["wallet_request", "wallet_entry", "connect"];
        let asks = names.iter().any(|name| start.get(name).is_some());
        self.wish = asks.then_some(start);
        self.refresh(home).await;
        if self.wish.is_some() {
            self.say(FIRST_THIS, Tone::Neutral);
        }
    }

    pub fn wait_ms(&self, now: u64) -> u32 {
        let next = self
            .due
            .first()
            .map_or(30_000, |due| due.saturating_sub(now));
        next.min(30_000) as u32
    }

    pub async fn on_time<H: Home>(&mut self, home: &mut H) {
        let now = home.now_ms();
        let later = self.due.split_off(&(now + 1));
        let passed = !std::mem::replace(&mut self.due, later).is_empty();
        if passed {
            self.refresh(home).await;
        }
    }

    pub async fn refresh<H: Home>(&mut self, home: &mut H) {
        self.now = home.now_ms();
        match read_book(home).await {
            Ok(book) => {
                self.trouble = match (&book.note, book.ready) {
                    (Some(note), false) => note.clone(),
                    (None, false) => "Wallet could not load your addresses.".into(),
                    _ => String::new(),
                };
                // Another window can have changed these as well.
                if !self.hidden_unsaved {
                    self.hidden = book.view.hidden;
                }
                if !self.currency_unsaved {
                    self.currency = book.view.currency();
                }
                self.unread = !book.ready;
                // A list that could not be read is not an empty one.
                if book.ready || !self.known {
                    self.book = book;
                }
                self.known = true;
            }
            Err(why) => {
                self.trouble = why.said;
                self.unread = true;
            }
        }
        self.load_requests(home).await;
        self.count();
        self.read_worth(home).await;
        self.grant_wish(home).await;
    }

    // Only a person opening or refreshing Activity asks Home to check again.
    async fn check_activity<H: Home>(&mut self, home: &mut H) {
        let checked = home.ask("check-activity", json!({})).await.is_ok();
        // A payment on a later page can change while the first stays the same.
        // Without one the rows stay where they are: a press on a row that Home
        // has just been told to forget would be lost.
        if checked && self.total > PAGE {
            self.pages.retain(|page, _| *page == 0);
            self.lists.renew(List::Activity);
        }
    }

    async fn load_requests<H: Home>(&mut self, home: &mut H) {
        let first = json!({"from": 0, "max": PAGE});
        match home.ask("requests", first).await.and_then(read::<Requests>) {
            Ok(list) if list.ready => {
                let mut list = list;
                for request in list.waiting.iter_mut().chain(&mut list.requests) {
                    self.apply_decision(request);
                }
                list.waiting.retain(Request::waits);
                self.update_payments(&list.requests);
                let same = list.total == self.total && self.pages.get(&0) == Some(&list.requests);
                if !same {
                    self.pages = BTreeMap::from([(0, list.requests)]);
                    self.total = list.total;
                    self.lists.renew(List::Activity);
                }
                self.waiting = list.waiting;
                self.requests_unread = false;
                let _ = home.badge(self.waiting.len().min(9_999) as u32).await;
                let looks_at = match &self.look {
                    Some(Look::Asked(request)) => request.request_id.clone(),
                    _ => String::new(),
                };
                // Answered in another window, or its time is over.
                let gone = !self.waiting.iter().any(|it| it.request_id == looks_at);
                if gone && !looks_at.is_empty() && !self.home_asks() {
                    self.look = None;
                    self.say(
                        "This request does not wait any more. Activity shows it.",
                        Tone::Neutral,
                    );
                } else if !looks_at.is_empty() {
                    self.read_again(&looks_at, home).await;
                }
            }
            Ok(_) => {
                self.requests_unread = true;
                self.say("Wallet could not load your requests.", Tone::Bad);
            }
            Err(why) => {
                self.requests_unread = true;
                self.say(why.said, Tone::Bad);
            }
        }
    }

    /// Only a completed payment with the same hash settles an open result.
    fn update_payments(&mut self, requests: &[Request]) {
        self.renew_past(requests);
        for result in &mut self.told {
            if result.title == PENDING_PAYMENT
                && !result.hash.is_empty()
                && requests.iter().any(|row| {
                    row.is_payment()
                        && row.status == "completed"
                        && row.transaction_hash.as_deref() == Some(result.hash.as_str())
                })
            {
                result.title = "Transaction sent".into();
            }
        }
    }

    /// The line of Activity that stands open says what Home knows now.
    fn renew_past(&mut self, requests: &[Request]) {
        let before = match &self.sheet {
            Sheet::Past(request) | Sheet::NotSent(request) => request.as_ref(),
            _ => return,
        };
        let same = |row: &&Request| row.request_id == before.request_id;
        if let Some(now) = requests.iter().find(same).filter(|row| *row != before) {
            self.sheet = Sheet::Past(Box::new(now.clone()));
        }
    }

    /// What a request signs can change while a person reads it.
    async fn read_again<H: Home>(&mut self, id: &str, home: &mut H) {
        if self.home_asks() {
            return;
        }
        let Ok(now) = self.read_request(id, home).await else {
            return;
        };
        let Some(Look::Asked(before)) = &mut self.look else {
            return;
        };
        if !now.waits() || **before == now {
            return;
        }
        let names = |it: &Request| (it.review_hash.clone(), it.payload_hash.clone());
        let other = !before.review_failed && names(before) != names(&now);
        **before = now;
        if other {
            self.say("This request changed. Read it again.", Tone::Warning);
        }
    }

    fn apply_decision(&self, request: &mut Request) {
        let Some(decided) = self.decided.get(&request.request_id) else {
            return;
        };
        if request.waits() && request.transaction_hash.is_none() {
            request.status = decided.status.into();
            if !decided.put_away {
                request.approved_at = None;
            }
        }
    }

    /// Makes the lists of a person out of Home's records.
    fn count(&mut self) {
        self.all = data::addresses(&self.book, &self.balances, &self.prices);
        self.lines = data::lines(&self.book);
        self.lists
            .keep(List::Addresses, self.all.iter().map(|it| it.key.as_str()));
        self.lists.keep(
            List::Waiting,
            self.waiting.iter().map(|it| it.request_id.as_str()),
        );
        let sendable: Vec<&str> = self
            .all
            .iter()
            .filter(|it| it.cannot_send().is_none())
            .map(|it| it.key.as_str())
            .collect();
        self.lists.keep(List::SendFrom, sendable.into_iter());
        for method in Method::ALL {
            let keys = self.lines.iter().filter(|line| line.method == method);
            self.lists
                .keep(List::Signers(method), keys.map(|line| line.key.as_str()));
        }
        let cannot = self.all.iter().filter(|it| it.cannot_send().is_some());
        self.lists
            .keep(List::CannotSend, cannot.map(|it| it.key.as_str()));
        self.check_front();
    }

    /// Nobody outside this computer hears of an address before the person looks
    /// at Wallet.
    async fn read_worth<H: Home>(&mut self, home: &mut H) {
        if !self.seen {
            return;
        }
        let busy = self
            .tasks
            .values()
            .any(|job| matches!(job, Job::Balances(_) | Job::Prices));
        if busy || !self.batches.is_empty() {
            self.again = true;
            return;
        }
        self.again = false;
        self.made_up = false;
        let wanted = data::wanted_balances(&self.book);
        self.old.retain(|key| wanted.contains(key));
        self.batches = wanted.chunks(BATCH).map(<[_]>::to_vec).collect();
        self.balances_read = self.batches.is_empty();
        match home.start("prices", json!({"shown": self.seen})).await {
            Ok(task) => {
                self.tasks.insert(task, Job::Prices);
            }
            Err(_) => self.prices_old = true,
        }
        self.next_batches(home).await;
    }

    async fn next_batches<H: Home>(&mut self, home: &mut H) {
        loop {
            let open = self
                .tasks
                .values()
                .filter(|job| matches!(job, Job::Balances(_)))
                .count();
            if open >= BATCHES_AT_ONCE {
                return;
            }
            let Some(batch) = self.batches.pop_front() else {
                break;
            };
            let of: Vec<Value> = batch
                .iter()
                .map(|(chain, address)| json!({"chain_namespace": chain, "address": address}))
                .collect();
            match home.start("balances", json!({"of": of})).await {
                Ok(task) => {
                    self.tasks.insert(task, Job::Balances(batch));
                }
                Err(_) => self.not_known(batch),
            }
        }
        let open = self
            .tasks
            .values()
            .any(|job| matches!(job, Job::Balances(_)));
        if !open {
            self.balances_read = true;
            self.after_worth(home).await;
        }
    }

    /// A balance that is not there stays unknown. One from before stays too, and
    /// is called old.
    fn not_known(&mut self, batch: Vec<(String, String)>) {
        for key in batch {
            if matches!(self.balances.get(&key), Some(Balance::Known(_))) {
                self.old.insert(key.clone());
            }
            self.balances.entry(key).or_insert(Balance::Unknown);
        }
    }

    async fn after_worth<H: Home>(&mut self, home: &mut H) {
        let open = self
            .tasks
            .values()
            .any(|job| matches!(job, Job::Balances(_) | Job::Prices));
        if open || !self.batches.is_empty() {
            return;
        }
        self.count();
        let refused = self
            .balances
            .values()
            .any(|balance| *balance == Balance::Refused);
        if refused || self.prices_none || self.prices_old {
            // A failed read is not a permission: the last answer stays.
            if let Ok(needs) = home.ask("access", json!({})).await.and_then(read::<Needs>) {
                self.needs = Some(needs);
            }
        } else {
            self.needs = None;
        }
        if self.again {
            Box::pin(self.read_worth(home)).await;
        }
    }

    /// Takes the window to what it was opened for. While the person writes or
    /// decides something here, that stays, and the other thing comes after it.
    async fn grant_wish<H: Home>(&mut self, home: &mut H) {
        if self.busy() {
            return;
        }
        let Some(wish) = self.wish.take() else { return };
        if self.said.0 == FIRST_THIS {
            self.said = Default::default();
        }
        let text = |key: &str| {
            wish.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        self.connector = None;
        let (request, entry) = (text("wallet_request"), text("wallet_entry"));
        if !request.is_empty() {
            self.look_at(&request, home).await;
        } else if !entry.is_empty() {
            let line = self.lines.iter().find(|line| line.key == entry);
            let id = line.and_then(|line| line.account_id.clone());
            let key = id.and_then(|id| {
                self.all
                    .iter()
                    .find(|address| address.holds(&id))
                    .map(|it| it.key.clone())
            });
            self.look = None;
            match key {
                Some(key) => {
                    self.arrive(List::Addresses, key.clone());
                    self.selected = key;
                    self.tab = Tab::Wallet;
                }
                None => {
                    let line = self.lines.iter().find(|line| line.key == entry);
                    if let Some((method, key)) = line.map(|it| (it.method, it.key.clone())) {
                        self.arrive(List::Signers(method), key);
                    }
                    self.tab = Tab::Signers;
                }
            }
        } else if wish.get("connect").is_some() {
            let method = Method::of_connector(&text("connect"));
            self.connector = method.connects().then_some(method);
            self.look = None;
            self.tab = Tab::Signers;
        }
    }

    /// Home brings this row into view once, with a new version of its list.
    fn arrive(&mut self, list: List, key: String) {
        self.lists.renew(list);
        self.arrived = Some((list, key, self.lists.version(list)));
    }

    async fn read_request<H: Home>(&self, id: &str, home: &mut H) -> Result<Request, Refused> {
        #[derive(serde::Deserialize)]
        struct One {
            request: Request,
        }
        let answer = home.ask("request", json!({"id": id})).await?;
        let mut request = read::<One>(answer)?.request;
        self.apply_decision(&mut request);
        if request.review.as_ref().is_some_and(|review| !review.fits()) {
            request.review = None;
        }
        Ok(request)
    }

    async fn look_at<H: Home>(&mut self, id: &str, home: &mut H) {
        self.close();
        self.look = None;
        match self.read_request(id, home).await {
            Ok(request) if !request.waits() => self.say(
                "This question is over. Activity shows it.",
                Tone::Neutral,
            ),
            Ok(request) => self.look = Some(Look::Asked(Box::new(request))),
            Err(why) if why.why == Why::NotFound => self.say(
                "This request is not there any more. Check Activity and any wallet you used, then go \
back to the app and start a new request.",
                Tone::Neutral,
            ),
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    // -- events --

    pub async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) {
        self.happened(event, home).await;
        if self.wish.is_some() {
            self.grant_wish(home).await;
        }
    }

    /// What a person did on a screen that says something else by now. It does
    /// nothing, and they hear that. What they wrote is still in the fields.
    pub fn late(&mut self, event: &Event) {
        let sends = matches!(
            event.what,
            Happening::Pressed(..)
                | Happening::RowPressed(..)
                | Happening::RowOpened(..)
                | Happening::FormSent(..)
                | Happening::Confirmed(..)
        );
        if sends {
            self.say(CHANGED, Tone::Warning);
        }
    }

    async fn happened<H: Home>(&mut self, event: Event, home: &mut H) {
        self.now = home.now_ms();
        let press = event.press;
        match event.what {
            Happening::Pressed(id) => self.pressed(&id, press, home).await,
            Happening::RowOpened(list, key) => self.row_opened(&list, key, home).await,
            Happening::RowPressed(list, key, item) => {
                self.row_pressed(&list, &key, &item, press, home).await;
            }
            Happening::RowsChosen(list, keys) if list == List::Addresses.id() => {
                if let Some(key) = keys.into_iter().next() {
                    self.marked = true;
                    self.selected = key;
                }
            }
            Happening::Typed(id, text) => self.typed(&id, text),
            Happening::FormSent(_, values) => {
                for FormValue { id, value } in values {
                    if let Filled::Text(text) = value {
                        self.typed(&id, text);
                    }
                }
                self.confirmed(home).await;
            }
            Happening::Toggled(id, on) if id == "hidden" => self.hide(on, home).await,
            Happening::Chosen(id, keys) if id == "currency" => {
                if let Some(currency) = keys.first().and_then(|key| Currency::named(key)) {
                    self.currency = currency;
                    let change = json!({"currency": currency.key()});
                    self.currency_unsaved = self.save_failed(change, home).await;
                }
            }
            Happening::PageShown(_, page) => {
                if let Some(tab) = Tab::ALL.into_iter().find(|tab| tab.id() == page) {
                    self.tab = tab;
                    self.connector = None;
                    if tab == Tab::Activity {
                        self.check_activity(home).await;
                        self.load_requests(home).await;
                    }
                }
            }
            Happening::Confirmed(_) => self.confirmed(home).await,
            Happening::Left(id) if id == "told" => self.told.clear(),
            Happening::Left(_) => self.left(),
            Happening::RowsWanted(id, version, first, count) => {
                self.rows_wanted(&id, version, first, count, home).await;
            }
            Happening::Ended(task, ending) => self.ended(task, ending, home).await,
            Happening::ServiceChanged(name) if name == "wallet" => self.refresh(home).await,
            // Money may have come since somebody looked the last time.
            Happening::WindowShown(_) if !self.seen => {
                self.seen = true;
                if self.known {
                    self.read_worth(home).await;
                }
            }
            Happening::WindowHidden => self.seen = false,
            _ => {}
        }
    }

    fn typed(&mut self, id: &str, text: String) {
        // What was wrong was wrong with the words before.
        match (&mut self.sheet, id) {
            (Sheet::Create { name, .. } | Sheet::Rename { name, .. }, "name") => *name = text,
            (
                Sheet::SendForm {
                    amount, problem, ..
                },
                "send.amount",
            ) if *amount != text => {
                (*amount, *problem) = (text, Problem::None);
            }
            (Sheet::SendForm { to, problem, .. }, "send.to") if *to != text => {
                (*to, *problem) = (text, Problem::None);
            }
            _ => {}
        }
    }

    async fn hide<H: Home>(&mut self, hidden: bool, home: &mut H) {
        self.hidden = hidden;
        self.hidden_unsaved = self.save_failed(json!({"hidden": hidden}), home).await;
    }

    /// Only what the person just changed: another window can have changed the
    /// other choice.
    async fn save_failed<H: Home>(&mut self, change: Value, home: &mut H) -> bool {
        let failed = home.ask("view", change).await.is_err();
        if failed {
            self.say(
                "Home could not keep this setting. It holds until you close Wallet.",
                Tone::Warning,
            );
        }
        failed
    }

    fn left(&mut self) {
        // What Home is doing for this page goes on and says what became of it.
        if self.working() {
            return self.close();
        }
        match std::mem::take(&mut self.sheet) {
            // Back to the step before, as every way back in Wallet.
            Sheet::NotSent(request) => self.open(Sheet::Past(request)),
            Sheet::Create { kind: Some(_), .. } => {
                self.open(Sheet::Create {
                    kind: None,
                    name: String::new(),
                });
            }
            _ => self.close(),
        }
    }

    async fn pressed<H: Home>(&mut self, id: &str, press: Option<u64>, home: &mut H) {
        self.said = Default::default();
        let asker = self.asker.take();
        // The same button can stand in two places of one screen.
        match id.strip_suffix(".here").unwrap_or(id) {
            "asker" => {
                if let Some((app, _)) = asker {
                    self.lead(&app, json!({}), press, home).await;
                }
            }
            "default-card" => self.selected.clear(),
            "payers" => self.open(Sheet::SendFrom),
            "next" => self.next(home).await,
            "look" => self.look_on_chain(home).await,
            "not-sent" => self.not_sent(home).await,
            "send" => self.open_send(),
            // A list from before still says where this person receives.
            "receive" => match self.shown().map(|it| it.key.clone()) {
                Some(key) => self.receive(key, home).await,
                None => self.info("Receive", "Create an address before you receive anything."),
            },
            // The button copies, and Home says when the clipboard has it.
            "copied" => {}
            "refresh" | "refresh.activity" => {
                if self.tab == Tab::Activity {
                    self.check_activity(home).await;
                }
                self.refresh(home).await;
            }
            "hide" => self.hide(!self.hidden, home).await,
            "create" => self.open(Sheet::Create {
                kind: None,
                name: String::new(),
            }),
            "create.evm" => self.open(Sheet::Create {
                kind: Some(Kind::Evm),
                name: String::new(),
            }),
            "create.bitcoin" => {
                self.open(Sheet::Create {
                    kind: Some(Kind::Bitcoin),
                    name: String::new(),
                });
            }
            "import" => {
                self.begin("import-key", json!({}), Job::ImportKey, home)
                    .await
            }
            "allow" => self.allow(home).await,
            "connect" | "all-wallets" => {
                self.connector = None;
                self.tab = Tab::Signers;
            }
            "phone" => self.connect_phone(press, home).await,
            "activity" => {
                self.told.clear();
                // A form that is open below stays as it is.
                if self.sheet == Sheet::None && !self.home_asks() {
                    self.look = None;
                }
                self.tab = Tab::Activity;
                self.check_activity(home).await;
                self.refresh(home).await;
            }
            "accounts" => {
                self.lead("system", json!({"settings": "account"}), press, home)
                    .await
            }
            "kit" => {
                self.lead("system", json!({"settings": "security"}), press, home)
                    .await
            }
            "back" => self.back(),
            "approve" => self.approve(press, home).await,
            "reject" => self.reject(press, home).await,
            "open-wallet" => {
                if let Some(Look::Asked(request)) = &self.look {
                    if let Way::Open(app) = request.way() {
                        let start = json!({"request_id": request.request_id});
                        self.lead(app, start, press, home).await;
                    }
                }
            }
            "pay" => self.pay(home).await,
            _ => {
                if let Some(at) = id.strip_prefix("record.").and_then(|at| at.parse().ok()) {
                    self.record(at, home).await;
                } else if let Some(at) = id.strip_prefix("asset.").and_then(|at| at.parse().ok()) {
                    self.asset(at);
                } else if let Some(key) = id.strip_prefix("connect.") {
                    if key == Method::WalletConnect.key() {
                        self.connect_phone(press, home).await;
                    } else {
                        // The wallet of a browser speaks only to Home's page.
                        let wallet = json!({"wallet": key});
                        let ids = self.book.accounts.iter().map(|it| it.account_id.clone());
                        let before = ids.collect();
                        self.begin("connect", wallet, Job::Connect { before }, home)
                            .await;
                    }
                }
            }
        }
    }

    async fn lead<H: Home>(&mut self, app: &str, start: Value, press: Option<u64>, home: &mut H) {
        if let Err(why) = home.open_app(press, app, start).await {
            self.say(why.said, Tone::Bad);
        }
    }

    /// The window of a phone's wallet begins with this press.
    async fn connect_phone<H: Home>(&mut self, press: Option<u64>, home: &mut H) {
        crate::browser::connected(self);
        self.lead(WALLETCONNECT, json!({"start": "1"}), press, home)
            .await;
    }

    fn back(&mut self) {
        self.run += 1;
        if let Some(Look::Paying(payment, _)) = self.look.take() {
            self.write_again(*payment, Problem::None);
        }
    }

    /// The form of this payment, with everything that was typed.
    fn write_again(&mut self, payment: Payment, problem: Problem) {
        self.look = None;
        self.open(Sheet::SendForm {
            key: payment.key,
            chain: payment.chain,
            to: payment.to,
            amount: payment.amount,
            problem,
        });
    }

    /// The request after the one that is read now.
    async fn next<H: Home>(&mut self, home: &mut H) {
        let Some(Look::Asked(request)) = &self.look else {
            return;
        };
        let at = |it: &Request| it.request_id == request.request_id;
        let after = self.waiting.iter().position(at).map_or(0, |at| at + 1);
        let next = self.waiting.get(after).or(self.waiting.first());
        if let Some(id) = next.map(|it| it.request_id.clone()) {
            self.look_at(&id, home).await;
        }
    }

    /// The payment that the person reads, when another wallet got it and nobody
    /// knows its end.
    fn unanswered(&self) -> Option<Request> {
        let request = match (&self.sheet, &self.look) {
            (Sheet::Past(request) | Sheet::NotSent(request), _) => request,
            (Sheet::None, Some(Look::Asked(request))) => request,
            _ => return None,
        };
        request.unanswered.then(|| (**request).clone())
    }

    async fn look_on_chain<H: Home>(&mut self, home: &mut H) {
        let Some(id) = self.unanswered().map(|it| it.request_id) else {
            return;
        };
        if self.seen_on_chain.get(&id) == Some(&Seen::Asking) {
            return;
        }
        let seen = match home.start("check-activity", json!({"id": id})).await {
            Ok(task) => {
                self.tasks.insert(task, Job::Look { id: id.clone() });
                Seen::Asking
            }
            Err(_) => Seen::Failed,
        };
        self.seen_on_chain.insert(id, seen);
    }

    async fn not_sent<H: Home>(&mut self, home: &mut H) {
        let Some(request) = self.unanswered() else {
            return;
        };
        if self.working() {
            return;
        }
        if !matches!(self.sheet, Sheet::NotSent(_)) {
            return self.open(Sheet::NotSent(Box::new(request)));
        }
        let word = json!({"id": request.request_id, "not_sent": true});
        match home.start("reject", word).await {
            Ok(task) => {
                let run = self.run;
                self.tasks.insert(task, Job::NotSent { run });
            }
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    /// The answer is given, and the app that waits for it lies behind Wallet.
    /// Wallet stays in front while somebody else waits, too. A press is good for
    /// some seconds only; after that the person goes back with a button.
    async fn answered<H: Home>(&mut self, request: &Request, press: Option<u64>, home: &mut H) {
        let app = request.capsule_id.clone();
        if app.is_empty() || app == "wallet" || !self.waiting.is_empty() || self.busy() {
            return;
        }
        if home.open_app(press, &app, json!({})).await.is_err() {
            self.asker = Some((app, request.app()));
        }
    }
}
