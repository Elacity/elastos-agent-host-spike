//! What Home tells Wallet, and the addresses a person sees made of it.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;

use crate::text::{self, chain, chain_name, coins, is_evm, Currency, Prices, BASE, BITCOIN, ESC};

pub const METAMASK: &str = "wallet-metamask";
pub const UNISAT: &str = "wallet-unisat";
pub const WALLETCONNECT: &str = "wallet-walletconnect";

/// One link of an address and a chain, as Home keeps it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Account {
    pub account_id: String,
    pub chain_namespace: String,
    pub address: String,
    pub proof_type: String,
    pub signing_available: bool,
    pub signing_status: Option<String>,
    pub label: Option<String>,
    pub connector_id: Option<String>,
    pub wallet_display_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DefaultAccount {
    pub account_id: String,
    pub intent: String,
    pub set_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SignIn {
    pub address: String,
    pub chain_namespace: String,
    pub connector: String,
    pub wallet_display_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Connections {
    pub metamask: bool,
    pub unisat: bool,
    pub walletconnect: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct View {
    pub hidden: bool,
    pub currency: String,
}

/// The answer of `read`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Book {
    pub ready: bool,
    pub note: Option<String>,
    pub accounts: Vec<Account>,
    /// Whether more of them follow after the last one here.
    pub more: bool,
    pub default_accounts: Vec<DefaultAccount>,
    pub sign_in: Vec<SignIn>,
    pub sign_in_ready: bool,
    pub connections: Connections,
    pub view: View,
}

impl View {
    pub fn currency(&self) -> Currency {
        Currency::named(&self.currency).unwrap_or_default()
    }
}

/// Someone who asked Wallet for something, and what became of it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Request {
    pub request_id: String,
    pub status: String,
    pub intent: String,
    pub capsule_id: String,
    pub requesting_app_name: Option<String>,
    pub requesting_origin: Option<String>,
    pub reason: String,
    pub address: String,
    pub chain_namespace: String,
    pub proof_type: String,
    pub connector_id: Option<String>,
    pub created_at: u64,
    pub expires_at: u64,
    pub completed_at: Option<u64>,
    pub rejected_at: Option<u64>,
    pub approved_at: Option<u64>,
    pub transaction_hash: Option<String>,
    pub signed_transaction_hash: Option<String>,
    pub wallet_outcome: Option<String>,
    pub review: Option<Review>,
    pub review_hash: Option<String>,
    pub payload_hash: Option<String>,
    /// How much went to whom, in one line, once that is known.
    pub paid: Option<String>,
    /// Another wallet got this payment and did not say what became of it.
    pub unanswered: bool,
    /// It could take something away, and nobody can say what it does.
    pub danger: bool,
    /// Home could not check now what another wallet would sign.
    pub review_failed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Requests {
    pub ready: bool,
    pub total: u32,
    pub waiting: Vec<Request>,
    pub requests: Vec<Request>,
}

/// What a signature or a payment holds, in the words that Home shows in its
/// own question too. Wallet draws every part or none.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Review {
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Heading(String),
    Warning(String),
    Note(String),
    Facts(Vec<Fact>),
    /// Text as it is signed, never cut.
    Long(String),
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub when: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Needs {
    pub needs: Vec<Need>,
    pub can_allow: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Need {
    pub host: String,
    pub purpose: String,
    pub network: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Balance {
    Known(u128),
    /// An owner has not allowed the address that knows it.
    Refused,
    Unknown,
}

pub type Balances = HashMap<(String, String), Balance>;

/// The way of saying yes that an address has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    BuiltIn,
    MetaMask,
    UniSat,
    WalletConnect,
    Other,
}

impl Method {
    pub const ALL: [Self; 5] = [
        Self::BuiltIn,
        Self::MetaMask,
        Self::UniSat,
        Self::WalletConnect,
        Self::Other,
    ];

    pub fn of(account: &Account) -> Self {
        match account.connector_id.as_deref() {
            _ if account.is_built_in() => Self::BuiltIn,
            Some(connector) => Self::of_connector(connector),
            None if account.proof_type == "siwe" => Self::MetaMask,
            None => Self::Other,
        }
    }

    pub fn of_connector(connector: &str) -> Self {
        match connector.strip_prefix("wallet-").unwrap_or(connector) {
            "metamask" => Self::MetaMask,
            "unisat" => Self::UniSat,
            "walletconnect" => Self::WalletConnect,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "Built-in addresses",
            Self::MetaMask => "MetaMask",
            Self::UniSat => "UniSat",
            Self::WalletConnect => "WalletConnect",
            Self::Other => "Other wallets",
        }
    }

    /// Whether a new address can come from this kind of wallet.
    pub fn connects(self) -> bool {
        matches!(self, Self::MetaMask | Self::UniSat | Self::WalletConnect)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::MetaMask => "metamask",
            Self::UniSat => "unisat",
            Self::WalletConnect => "walletconnect",
            Self::Other => "other",
        }
    }
}

/// The names that Home gives by itself, one for each chain it makes keys for.
const USUAL_NAMES: [(&str, &str); 3] = [
    (ESC, "ELA Wallet"),
    (BASE, "Spending"),
    (BITCOIN, "Savings"),
];

impl Account {
    pub fn is_built_in(&self) -> bool {
        matches!(
            self.proof_type.as_str(),
            "managed_evm" | "managed_btc_p2wpkh"
        )
    }

    /// Whether the address is also this person's on the other EVM chains. A key
    /// is; a contract wallet exists only on the chain it was linked on.
    pub fn serves_all_evm(&self) -> bool {
        is_evm(&self.chain_namespace) && matches!(self.proof_type.as_str(), "managed_evm" | "siwe")
    }

    pub fn can_sign_here(&self) -> bool {
        self.signing_available || self.signing_status.as_deref() == Some("managed_key_available")
    }

    /// The name the person gave, or none.
    fn own_name(&self) -> Option<String> {
        let label = text::clean(self.label.as_deref().unwrap_or_default());
        let label = label
            .strip_prefix("Passkey approval (")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(&label);
        let given_by_home = [
            "",
            "External account",
            "Elastos Smart Chain",
            "Base",
            "Bitcoin",
        ]
        .contains(&label);
        (!given_by_home).then(|| text::cut(label, 200))
    }

    fn name(&self) -> String {
        let usual = USUAL_NAMES
            .iter()
            .find(|(chain, _)| *chain == self.chain_namespace);
        self.own_name().unwrap_or_else(|| match usual {
            _ if !self.is_built_in() => reported_name(self.wallet_display_name.as_deref()),
            Some((_, name)) => (*name).into(),
            None => format!("{} address", chain_name(&self.chain_namespace)),
        })
    }

    fn chains(&self) -> Vec<String> {
        if self.serves_all_evm() {
            return vec![ESC.into(), BASE.into()];
        }
        vec![self.chain_namespace.clone()]
    }

    /// What balance this is: a chain and an address without its upper case.
    fn balance_key(&self, namespace: &str) -> (String, String) {
        balance_key(namespace, &self.address)
    }
}

pub fn balance_key(namespace: &str, address: &str) -> (String, String) {
    let address = if is_evm(namespace) {
        address.to_ascii_lowercase()
    } else {
        address.into()
    };
    (namespace.into(), address)
}

/// The name of one address that has several records. An earlier Home gave each
/// of them its own, and the name does not change with the default chain. What
/// the person wrote counts first.
fn name_of(records: &[Account]) -> String {
    let place = |record: &&Account| {
        let known = |(chain, _): &(&str, &str)| *chain == record.chain_namespace;
        USUAL_NAMES
            .iter()
            .position(known)
            .unwrap_or(USUAL_NAMES.len())
    };
    let written = |record: &&Account| {
        let name = record.own_name();
        name.is_some_and(|name| !USUAL_NAMES.iter().any(|(_, usual)| *usual == name))
    };
    records
        .iter()
        .filter(written)
        .min_by_key(place)
        .or_else(|| records.iter().min_by_key(place))
        .map(Account::name)
        .unwrap_or_default()
}

/// The name of a row. One that Home would refuse is replaced by its sum.
fn row_key(key: String) -> String {
    if elastos_frame_rules::v3::check_key(&key).is_ok() {
        return key;
    }
    let sum = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("unusual-{sum:016x}")
}

pub const YOUR_WALLET: &str = "Your wallet";

/// A name that another wallet says of itself. It is shown and never trusted.
pub fn reported_name(name: Option<&str>) -> String {
    name.map(text::clean)
        .filter(|name| !name.is_empty() && name.chars().count() <= 40)
        .unwrap_or(YOUR_WALLET.into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub chain: String,
    pub coin: &'static str,
    pub account_id: String,
    pub units: Option<u128>,
    pub decimals: u32,
    pub amount: f64,
    pub usd: f64,
    pub change: f64,
    pub has_price: bool,
}

impl Asset {
    pub fn held(&self) -> bool {
        self.units.is_some_and(|units| units > 0)
    }

    /// All of it, to the last digit, with the name of the coin.
    pub fn exact(&self) -> String {
        let units = self.units.unwrap_or_default();
        format!("{} {}", text::exact(units, self.decimals), self.coin)
    }
}

/// Each coin with its own amount. Only amounts of one coin are added.
pub fn coin_amounts<'a>(assets: impl Iterator<Item = &'a Asset>) -> String {
    let mut coins: Vec<(&str, f64)> = Vec::new();
    for asset in assets.filter(|asset| asset.held()) {
        match coins.iter_mut().find(|(coin, _)| *coin == asset.coin) {
            Some((_, amount)) => *amount += asset.amount,
            None => coins.push((asset.coin, asset.amount)),
        }
    }
    let each = coins
        .iter()
        .map(|(coin, amount)| format!("{} {coin}", text::number(*amount, 6)));
    each.collect::<Vec<_>>().join(" + ")
}

/// What a person calls an address: one card, whatever chains it stands on.
#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub key: String,
    pub method: Method,
    pub records: Vec<Account>,
    /// The record that the person uses by default, or the first.
    pub first: usize,
    pub name: String,
    pub chains: String,
    pub assets: Vec<Asset>,
}

impl Address {
    pub fn record(&self) -> &Account {
        &self.records[self.first]
    }

    pub fn address(&self) -> &str {
        &self.record().address
    }

    pub fn built_in(&self) -> bool {
        self.record().is_built_in()
    }

    pub fn holds(&self, account_id: &str) -> bool {
        self.records
            .iter()
            .any(|record| record.account_id == account_id)
    }

    /// The name that the wallet itself reports, when it says more than `name`.
    pub fn reported(&self) -> Option<String> {
        let reported = reported_name(self.record().wallet_display_name.as_deref());
        (!self.built_in() && reported != YOUR_WALLET && reported != self.name).then_some(reported)
    }

    pub fn incomplete(&self) -> bool {
        self.assets.iter().any(|asset| asset.units.is_none())
    }

    /// A balance that could not be checked is unknown, never zero.
    pub fn known(&self) -> bool {
        self.assets.iter().any(|asset| asset.units.is_some())
            && (self.holds_coins() || !self.incomplete())
    }

    pub fn holds_coins(&self) -> bool {
        self.funded().next().is_some()
    }

    /// Whether its worth can be said. With one held coin without a price, the
    /// sum of the others is not what is here.
    pub fn has_price(&self) -> bool {
        self.assets.iter().any(|asset| asset.has_price)
            && self.funded().all(|asset| asset.has_price)
    }

    pub fn usd(&self) -> f64 {
        self.assets.iter().map(|asset| asset.usd).sum()
    }

    pub fn funded(&self) -> impl Iterator<Item = &Asset> {
        self.assets.iter().filter(|asset| asset.held())
    }

    /// What a page that is open for this address was opened for: its chains,
    /// each with its kind of key.
    pub fn keys(&self) -> Vec<(String, String)> {
        let of = |it: &Account| (it.chain_namespace.clone(), it.proof_type.clone());
        self.records.iter().map(of).collect()
    }

    /// Built in, kept with a key on this computer, and on a chain Home sends on.
    pub fn cannot_send(&self) -> Option<&'static str> {
        let record = self.record();
        if !is_evm(&record.chain_namespace) {
            return Some("Sending works for built-in EVM addresses that your passkey protects.");
        }
        if ![ESC, BASE].contains(&record.chain_namespace.as_str()) {
            return Some("Home cannot send on this chain yet.");
        }
        if !record.is_built_in() {
            return Some("Send from the wallet that holds this address.");
        }
        match record.signing_status.as_deref() {
            _ if record.can_sign_here() => None,
            Some("managed_key_missing") => Some(
                "This built-in address is missing its key. Import its recovery key, or create a new address.",
            ),
            Some("managed_key_unavailable") => Some(
                "This address cannot be unlocked on this computer. Import its recovery key, or create a new address.",
            ),
            _ => Some("This built-in address cannot sign on this computer yet."),
        }
    }

    pub fn balance_text(&self, currency: Currency, prices: &Prices) -> String {
        if !self.known() {
            return "—".into();
        }
        let usd = self.usd();
        if self.holds_coins() && (!self.has_price() || !usd.is_finite() || usd == 0.0) {
            return coin_amounts(self.assets.iter());
        }
        if self.has_price() || !prices.is_empty() {
            return text::money(usd, currency, prices);
        }
        let coin = self.assets.first().map_or("", |asset| asset.coin);
        format!("0 {coin}").trim().to_string()
    }
}

/// The addresses in the order Home keeps them.
pub fn addresses(book: &Book, balances: &Balances, prices: &Prices) -> Vec<Address> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<(String, Method, Vec<Account>)> = Vec::new();
    for account in &book.accounts {
        let method = Method::of(account);
        let address = account.address.to_lowercase();
        let key = if is_evm(&account.chain_namespace) {
            format!("{}:eip155:{address}", method.key())
        } else {
            format!("{}:{}:{address}", method.key(), account.chain_namespace)
        };
        let place = *places.entry(key.clone()).or_insert_with(|| {
            groups.push((key, method, Vec::new()));
            groups.len() - 1
        });
        groups[place].2.push(account.clone());
    }
    let defaults: Vec<&str> = book
        .default_accounts
        .iter()
        .map(|default| default.account_id.as_str())
        .collect();
    groups
        .into_iter()
        .map(|(key, method, records)| {
            let first = records
                .iter()
                .position(|record| defaults.contains(&record.account_id.as_str()))
                .unwrap_or(0);
            address_of(key, method, records, first, balances, prices)
        })
        .collect()
}

fn address_of(
    key: String,
    method: Method,
    records: Vec<Account>,
    first: usize,
    balances: &Balances,
    prices: &Prices,
) -> Address {
    let mut namespaces: Vec<String> = Vec::new();
    let everywhere = records.iter().find(|record| record.serves_all_evm());
    for namespace in everywhere.map_or_else(
        || {
            records
                .iter()
                .map(|record| record.chain_namespace.clone())
                .collect()
        },
        Account::chains,
    ) {
        if !namespaces.contains(&namespace) {
            namespaces.push(namespace);
        }
    }
    let assets = namespaces
        .iter()
        .filter_map(|namespace| {
            let chain = chain(namespace)?;
            let record = records
                .iter()
                .find(|record| record.chain_namespace == *namespace)
                .unwrap_or(&records[0]);
            let units = match balances.get(&record.balance_key(namespace)) {
                Some(Balance::Known(units)) => Some(*units),
                _ => None,
            };
            let amount = units.map_or(0.0, |units| coins(units, chain.decimals));
            let price = prices.get(chain.coin);
            Some(Asset {
                chain: namespace.clone(),
                coin: chain.coin,
                account_id: record.account_id.clone(),
                units,
                decimals: chain.decimals,
                amount,
                usd: amount * price.map_or(0.0, |price| price.usd),
                change: price.map_or(0.0, |price| price.change),
                has_price: price.is_some(),
            })
        })
        .collect();
    let chains = if everywhere.is_some() {
        "EVM".to_string()
    } else {
        let names: Vec<String> = namespaces
            .iter()
            .map(|namespace| chain_name(namespace))
            .collect();
        text::cut(&names.join(" and "), 200)
    };
    let name = name_of(&records);
    Address {
        key: row_key(key),
        method,
        records,
        first,
        name,
        chains,
        assets,
    }
}

/// Every balance that the addresses need, each once.
pub fn wanted_balances(book: &Book) -> Vec<(String, String)> {
    let mut wanted = BTreeMap::new();
    for account in &book.accounts {
        if account.address.trim().is_empty() {
            continue;
        }
        for namespace in account.chains() {
            if chain(&namespace).is_some() {
                let next = wanted.len();
                wanted
                    .entry(account.balance_key(&namespace))
                    .or_insert(next);
            }
        }
    }
    let mut wanted: Vec<_> = wanted.into_iter().collect();
    wanted.sort_by_key(|(_, place)| *place);
    wanted.into_iter().map(|(key, _)| key).collect()
}

/// The address that stands on the card: the one the person looks at, or the
/// one they use by default, or the first.
pub fn shown<'a>(all: &'a [Address], book: &Book, selected: &str) -> Option<&'a Address> {
    let latest = |payments: bool| {
        book.default_accounts
            .iter()
            .filter(|default| !payments || default.intent == "transaction_intent")
            .max_by_key(|default| default.set_at)
    };
    let default = latest(true).or_else(|| latest(false));
    all.iter()
        .find(|address| address.key == selected)
        .or_else(|| {
            all.iter()
                .find(|address| default.is_some_and(|it| address.holds(&it.account_id)))
        })
        .or_else(|| all.first())
}

/// Two connections can show the same funds. Count them once, in card order.
pub fn portfolio(all: &[Address]) -> impl Iterator<Item = &Asset> {
    let mut seen = HashSet::new();
    all.iter()
        .flat_map(|card| card.funded().map(move |asset| (card, asset)))
        .filter_map(move |(card, asset)| {
            let key = balance_key(&asset.chain, card.address());
            seen.insert(key).then_some(asset)
        })
}

/// How much more or less all of it is worth than a day ago, in per cent.
pub fn change_of_a_day(all: &[Address]) -> f64 {
    let (mut now, mut before) = (0.0, 0.0);
    for asset in portfolio(all) {
        if asset.has_price && asset.amount > 0.0 {
            now += asset.usd;
            before += asset.usd / (1.0 + asset.change / 100.0);
        }
    }
    if before > 0.0 && before.is_finite() {
        (now - before) / before * 100.0
    } else {
        0.0
    }
}

/// One line under "Wallets & signers": an address and what it is used for.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub key: String,
    pub method: Method,
    pub name: String,
    pub address: String,
    pub chain: String,
    pub signs_in: bool,
    /// The record that a removal takes away. A pure sign-in has none.
    pub account_id: Option<String>,
    /// The person's own name for it, beside the one that the wallet reports.
    pub label: Option<String>,
    pub built_in: bool,
}

/// One address stands here once for each chain, and is still one address.
pub fn count_addresses<'a>(lines: impl Iterator<Item = &'a Line>) -> usize {
    let one = |line: &Line| line.address.to_lowercase();
    lines
        .map(one)
        .collect::<std::collections::HashSet<_>>()
        .len()
}

impl Line {
    pub fn used_for(&self) -> &'static str {
        match (self.built_in, self.account_id.is_some(), self.signs_in) {
            (true, ..) => "",
            (_, true, true) => "Payments in Wallet · Sign-in managed in System > Accounts",
            (_, true, false) => "Payments in Wallet · Sign-in available in System > Accounts",
            (_, false, _) => "Sign-in managed in System > Accounts",
        }
    }
}

/// Every address of the person with its uses, one line for each chain.
pub fn lines(book: &Book) -> Vec<Line> {
    let mut places: HashMap<(String, String), usize> = HashMap::new();
    let mut lines: Vec<Line> = Vec::new();
    for account in &book.accounts {
        let key = account.balance_key(&account.chain_namespace);
        if places.contains_key(&key) {
            continue;
        }
        places.insert(key.clone(), lines.len());
        let method = Method::of(account);
        let reported = reported_name(account.wallet_display_name.as_deref());
        lines.push(Line {
            key: row_key(format!("{}:{}", key.0, key.1)),
            method,
            name: match method {
                Method::BuiltIn => account.name(),
                Method::Other => reported,
                _ if reported == YOUR_WALLET => method.label().into(),
                _ => reported,
            },
            address: account.address.clone(),
            chain: account.chain_namespace.clone(),
            signs_in: false,
            account_id: Some(account.account_id.clone()),
            label: account.own_name(),
            built_in: account.is_built_in(),
        });
    }
    for method in &book.sign_in {
        let key = balance_key(&method.chain_namespace, &method.address);
        if let Some(place) = places.get(&key) {
            lines[*place].signs_in = true;
            continue;
        }
        places.insert(key.clone(), lines.len());
        let kind = Method::of_connector(&method.connector);
        let reported = reported_name(method.wallet_display_name.as_deref());
        lines.push(Line {
            key: row_key(format!("{}:{}", key.0, key.1)),
            method: kind,
            name: if reported == YOUR_WALLET && kind != Method::Other {
                kind.label().into()
            } else {
                reported
            },
            address: method.address.clone(),
            chain: method.chain_namespace.clone(),
            signs_in: true,
            account_id: None,
            label: None,
            built_in: false,
        });
    }
    lines
}
