//! Protected items: what this Home holds, what the market lists, one item with
//! its offers, and how a purchase stands. A price, a quantity and who may open
//! an item are Home's own answers; a title and a cover are what the maker of
//! the item wrote.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::store::text;
use crate::words::{count, cut, decimal, hex, outside, short_address};

pub const MOST_HELD: usize = 128;
pub const MOST_OFFERS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Available,
    Creator,
    Purchased,
}

impl Access {
    fn read(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "available" => Self::Available,
            "creator" => Self::Creator,
            "purchased" => Self::Purchased,
            _ => return None,
        })
    }
}

/// The app that shows an item, by the kind that Home names. What has none
/// goes to Reader, which says what it cannot show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viewer {
    Player,
    Reader,
}

impl Viewer {
    pub fn read(value: &Value) -> Self {
        match value.as_str() {
            Some("media") => Self::Player,
            _ => Self::Reader,
        }
    }

    pub fn app(self) -> &'static str {
        match self {
            Self::Player => "elacity-player",
            Self::Reader => "elacity-reader",
        }
    }
}

pub fn is_mint(value: &str) -> bool {
    let hex = |ch: u8| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch);
    value.len() == 64 && value.bytes().all(hex)
}

pub fn is_address(value: &str) -> bool {
    let hex = |ch: u8| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch);
    value.len() == 42 && value.starts_with("0x") && value.bytes().skip(2).all(hex)
}

fn is_number(value: &str) -> bool {
    decimal(value).is_some()
}

/// `Qm…` or `b…`, the two spellings of the name of a content.
pub fn is_content(value: &str) -> bool {
    let old = |ch: char| ch.is_ascii_alphanumeric() && !matches!(ch, '0' | 'O' | 'I' | 'l');
    let new = |ch: char| ch.is_ascii_lowercase() || ('2'..='7').contains(&ch);
    match value.strip_prefix("Qm") {
        Some(rest) => rest.len() == 44 && rest.chars().all(old),
        None => value
            .strip_prefix('b')
            .is_some_and(|rest| (45..=95).contains(&rest.len()) && rest.chars().all(new)),
    }
}

/// A link that somebody passed on: it names the folder of one item and
/// nothing else. A file inside the folder is cut off.
pub fn link(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let (scheme, rest) = typed.split_once("://")?;
    let folder = match scheme {
        "ipfs" => rest.split_once('/').map_or(rest, |(folder, file)| {
            if file.is_empty() || file.contains('/') {
                ""
            } else {
                folder
            }
        }),
        "elastos" => rest,
        _ => return None,
    };
    is_content(folder).then(|| format!("{scheme}://{folder}"))
}

/// What Home is asked for with a link that somebody passed on: the folder of an
/// item, or its name on the chain, as `https://base.ela.city/…` writes it.
pub fn start(typed: &str) -> Option<Value> {
    let typed = typed.trim();
    let (scheme, rest) = typed.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" {
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let folder = match scheme.as_str() {
            "elastos" => rest.strip_suffix("/metadata.json").unwrap_or(rest),
            _ => rest,
        };
        return link(&format!("{scheme}://{folder}")).map(|link| json!({"token_uri": link}));
    }
    let path = rest.split(['?', '#']).next()?;
    let (host, path) = path.split_once('/')?;
    if !host.eq_ignore_ascii_case("base.ela.city") {
        return None;
    }
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    if let Some(folder) = parts.iter().find(|part| is_content(part)) {
        return Some(json!({"token_uri": format!("elastos://{folder}")}));
    }
    parts.windows(2).find_map(|pair| {
        let ledger = pair[0].to_ascii_lowercase();
        let token = hex(pair[1]).filter(|_| is_address(&ledger))?;
        Some(json!({"item": {"ledger": ledger, "token_id": token}}))
    })
}

/// One item on a shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Home's own copy or listing. None: only the market knows this item.
    pub mint: Option<String>,
    pub chain: Option<String>,
    pub ledger: String,
    pub token: String,
    pub name: String,
    pub mime: String,
    pub codecs: String,
    pub viewer: Viewer,
    pub quantity: String,
    /// Empty when nobody knows it: that is no price of zero.
    pub price: String,
    pub coin: String,
    pub seller: String,
    pub published_at: u64,
    pub metadata: Option<String>,
    pub access: Access,
    /// A purchase that this person started and Home still holds.
    pub buying: bool,
    pub kept: String,
    pub link: Option<String>,
}

impl Item {
    /// The key of its row. An item without a copy here has the name that its
    /// chain gives it, so two of them never share a title or a cover.
    pub fn key(&self) -> String {
        self.mint.clone().unwrap_or_else(|| self.asset())
    }

    pub fn asset(&self) -> String {
        asset(&self.ledger, &self.token)
    }

    /// Whether this is the item with that key.
    pub fn is(&self, key: &str) -> bool {
        match &self.mint {
            Some(mint) => mint == key,
            None => key.split_once('|') == Some((self.ledger.as_str(), self.token.as_str())),
        }
    }

    pub fn priced(&self) -> bool {
        !self.price.is_empty()
    }

    /// Nobody sells it, and it costs nothing: it comes with a channel.
    pub fn of_channel(&self) -> bool {
        self.quantity == "0" && self.price == "0"
    }

    pub fn sold_out(&self) -> bool {
        self.quantity == "0" && self.priced() && !self.of_channel()
    }

    /// The terms that a person looks at before they buy it.
    pub fn terms(&self) -> [String; 3] {
        [&self.price, &self.coin, &self.seller].map(String::clone)
    }

    /// One row of what this Home holds.
    pub fn held(row: &Value) -> Option<Self> {
        let field = |name: &str| row[name].as_str();
        let checked = &row["availability"];
        let kept = match checked["status"].as_str()? {
            "last_verified_fetch" => "Its description was checked".into(),
            "last_verified_receipt" => {
                let (seen, all) = (
                    checked["observed_replicas"].as_u64()?,
                    checked["required_replicas"].as_u64()?,
                );
                format!("{seen} of {} checked", count(all, "copy", "copies"))
            }
            _ => return None,
        };
        let item = Self {
            mint: Some(field("mint_id").filter(|mint| is_mint(mint))?.into()),
            chain: Some(field("chain_namespace")?.into()),
            ledger: field("ledger")?.to_ascii_lowercase(),
            token: field("token_id")?.to_ascii_lowercase(),
            name: Some(text(row, "display_name", 256)).filter(|name| !name.is_empty())?,
            mime: text(row, "mime_type", 256),
            codecs: text(row, "codecs", 256),
            viewer: match field("content_kind")? {
                "media" => Viewer::Player,
                "object" => Viewer::Reader,
                _ => return None,
            },
            quantity: decimal(field("quantity")?)?,
            price: decimal(field("price")?)?,
            coin: field("pay_token")?.into(),
            seller: field("seller_address")?.into(),
            published_at: row["published_at"].as_u64().unwrap_or_default(),
            metadata: field("metadata_cid")
                .filter(|cid| is_content(cid))
                .map(str::to_owned),
            access: Access::read(&row["access_state"])?,
            buying: row["purchase_in_flight"].as_bool()?,
            kept,
            link: field("listing_uri").and_then(link),
        };
        let named = is_address(&item.ledger) && is_number(&item.token);
        (named && is_address(&item.coin) && is_address(&item.seller)).then_some(item)
    }

    /// One row of what this person bought on the market and Home has no copy
    /// of. Home knows no title of it; the folder of the item has one.
    pub fn bought(row: &Value) -> Option<Self> {
        let field = |name: &str| row[name].as_str().map(str::to_owned);
        Some(Self {
            mint: None,
            chain: Some(field("chain_namespace")?),
            ledger: field("ledger").filter(|ledger| is_address(ledger))?,
            token: field("token_id").filter(|token| is_number(token))?,
            name: "Protected item".into(),
            mime: "application/octet-stream".into(),
            codecs: String::new(),
            viewer: Viewer::Reader,
            quantity: String::new(),
            price: String::new(),
            coin: String::new(),
            seller: field("seller_address").unwrap_or_default(),
            published_at: row["bought_at"].as_u64().unwrap_or_default(),
            metadata: field("metadata_cid").filter(|cid| is_content(cid)),
            access: Access::Purchased,
            buying: false,
            kept: String::new(),
            link: None,
        })
    }

    /// One row of the market.
    pub fn listed(row: &Value) -> Option<Self> {
        let field = |name: &str| row[name].as_str();
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|ch| ch.is_ascii_digit());
        let ledger = field("ledger").filter(|ledger| is_address(ledger))?;
        let small = |text: &str| !text.bytes().any(|ch| ch.is_ascii_uppercase());
        let token = field("tokenId")
            .filter(|token| token.len() <= 66 && token.starts_with("0x") && small(token))?;
        let mint = field("mintId").filter(|mint| is_mint(mint));
        // The market names a kind where a listing names a type of file.
        let mime = match field("contentCategory").unwrap_or_default() {
            "video" => "video/*",
            "audio" => "audio/*",
            "image" => "image/*",
            "document" | "comic" => "application/pdf",
            "ebook" => "application/epub+zip",
            "article" => "text/plain",
            _ => "application/octet-stream",
        };
        Some(Self {
            mint: mint.map(str::to_owned),
            chain: None,
            ledger: ledger.into(),
            token: token.into(),
            name: Some(text(row, "displayName", 256))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Protected item".into()),
            mime: mime.into(),
            codecs: String::new(),
            viewer: Viewer::read(&row["contentKind"]),
            quantity: row["quantity"].as_u64().unwrap_or_default().to_string(),
            price: field("price")
                .filter(|_| row["accessState"] != "price_unavailable")
                .and_then(|price| match digits(price) {
                    true if price.len() <= 78 => Some(price.to_string()),
                    _ => decimal(price),
                })
                .unwrap_or_default(),
            coin: field("payToken").unwrap_or_default().into(),
            seller: field("sellerAddress").unwrap_or_default().into(),
            published_at: row["publishedAt"].as_u64().unwrap_or_default(),
            metadata: field("metadataCid")
                .filter(|cid| is_content(cid))
                .map(str::to_owned),
            access: Access::read(&row["accessState"]).unwrap_or(Access::Available),
            buying: false,
            kept: String::new(),
            link: None,
        })
    }

    pub fn group(&self) -> Group {
        let mime = self.mime.to_ascii_lowercase();
        let document = [
            "text/",
            "application/pdf",
            "application/epub+zip",
            "application/msword",
            "application/vnd.openxmlformats-officedocument",
            "application/vnd.oasis.opendocument",
        ];
        match mime.as_str() {
            mime if mime.starts_with("video/") => Group::Videos,
            mime if mime.starts_with("audio/") => Group::Audio,
            mime if mime.starts_with("image/") => Group::Images,
            mime if document.iter().any(|kind| mime.starts_with(kind)) => Group::Documents,
            _ => Group::Other,
        }
    }

    /// Who listed it. A seller is public; the person's own account never gets
    /// here.
    pub fn by(&self) -> String {
        match self.access {
            Access::Creator => "by you".into(),
            _ if self.seller.is_empty() => String::new(),
            _ => format!("by {}", short_address(&self.seller)),
        }
    }
}

pub fn asset(ledger: &str, token: &str) -> String {
    format!(
        "{}|{}",
        ledger.to_ascii_lowercase(),
        token.to_ascii_lowercase()
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Videos,
    Audio,
    Documents,
    Images,
    Other,
}

impl Group {
    pub const ALL: [Self; 5] = [
        Self::Videos,
        Self::Audio,
        Self::Documents,
        Self::Images,
        Self::Other,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Videos => "videos",
            Self::Audio => "audio",
            Self::Documents => "documents",
            Self::Images => "images",
            Self::Other => "other",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Videos => "Videos",
            Self::Audio => "Audio",
            Self::Documents => "Documents",
            Self::Images => "Images",
            Self::Other => "Other",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.id() == id)
    }
}

/// A channel that publishes items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub about: String,
    pub kinds: Vec<String>,
    pub items: u64,
    pub picture: Option<String>,
}

impl Channel {
    pub fn read(row: &Value) -> Option<Self> {
        let id = row["id"].as_str().filter(|id| is_address(id))?;
        let name = text(row, "name", 200);
        Some(Self {
            id: id.into(),
            name: if name.is_empty() {
                short_address(id)
            } else {
                name
            },
            about: Some(text(row, "about", 500))
                .filter(|about| !about.is_empty())
                .unwrap_or_else(|| short_address(id)),
            kinds: crate::store::list(row, "kinds")
                .into_iter()
                .take(4)
                .collect(),
            items: row["items"].as_u64().unwrap_or_default(),
            picture: row["picture"].as_str().map(str::to_owned),
        })
    }
}

/// How a chain names one item. It goes back to Home exactly as it came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub chain: String,
    pub network: String,
    pub ledger: String,
    pub token: String,
    pub operative: String,
    pub kid: Option<String>,
}

impl Name {
    fn read(value: &Value) -> Option<Self> {
        let field = |name: &str| value[name].as_str().map(str::to_owned);
        let short = |text: &String| text.len() <= 256 && !text.chars().any(char::is_control);
        let name = Self {
            chain: field("chain_namespace").filter(short)?,
            network: field("network").filter(short)?,
            ledger: field("ledger").filter(|ledger| is_address(ledger))?,
            token: field("token_id").filter(|token| is_number(token))?,
            operative: field("operative").filter(|operative| is_address(operative))?,
            kid: field("kid"),
        };
        Some(name)
    }

    pub fn asset(&self) -> String {
        asset(&self.ledger, &self.token)
    }

    /// The item as a request names it. Home finds the rest on the chain.
    fn claim(&self) -> Value {
        let mut claim = json!({
            "chain_namespace": self.chain,
            "network": self.network,
            "ledger": self.ledger,
            "token_id": self.token,
        });
        if let Some(kid) = &self.kid {
            claim["kid"] = json!(kid);
        }
        claim
    }

    pub fn copy(&self) -> Value {
        json!({"item": self.claim()})
    }
}

/// What one seller asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    pub seller: String,
    pub quantity: String,
    /// As the chain writes it: a purchase sends exactly this back.
    price: String,
    pub coin: String,
    /// The seller took it back while the person looked at it.
    pub gone: bool,
}

impl Terms {
    fn read(value: &Value) -> Option<Self> {
        let field = |name: &str| value[name].as_str().map(str::to_owned);
        Some(Self {
            seller: field("seller").filter(|seller| is_address(seller))?,
            quantity: decimal(&field("quantity")?)?,
            price: field("price").filter(|price| is_number(price))?,
            coin: field("pay_token").filter(|coin| is_address(coin))?,
            gone: false,
        })
    }

    pub fn price(&self) -> String {
        decimal(&self.price).unwrap_or_default()
    }
}

/// Where an item opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opens {
    Here,
    /// Home could not prove yet that it opens here.
    Unproven,
    Elsewhere,
    Unknown,
}

/// One item with everything a purchase is decided on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub name: Name,
    pub uri: String,
    pub title: String,
    pub about: String,
    pub picture: Option<String>,
    pub kind: String,
    pub opens: Opens,
    pub offers: Vec<Terms>,
    pub more_offers: bool,
    pub access: Access,
    /// The chain did not say whether this person has it.
    pub access_unknown: bool,
    /// This Home cannot reach whoever keeps the keys of the item.
    pub keys_away: bool,
    /// Home's own sign for the account that the answer is about.
    pub account: Option<String>,
    pub no_holder: bool,
    /// What the person's account has of each coin that an offer names.
    pub has: BTreeMap<String, String>,
}

impl Listing {
    pub fn read(value: &Value) -> Option<Self> {
        let asset = &value["asset"];
        let offers = value["offers"].as_array();
        let offers: Option<Vec<_>> = offers.into_iter().flatten().map(Terms::read).collect();
        let offers = offers.filter(|offers| offers.len() <= MOST_OFFERS)?;
        let mime = text(asset, "mime_type", 256);
        let title = text(asset, "title", 1_000);
        Some(Self {
            name: Name::read(&value["item"])?,
            uri: asset["uri"]
                .as_str()
                .filter(|uri| uri.starts_with("elastos://") && link(uri).is_some())?
                .into(),
            title: if title.is_empty() {
                "Protected item".into()
            } else {
                title
            },
            about: text(asset, "description", 1_000),
            picture: asset["picture"].as_str().map(str::to_owned),
            kind: if mime.is_empty() {
                text(asset, "category", 256)
            } else {
                mime
            },
            opens: match asset["readability"].as_str()? {
                "verified" => Opens::Here,
                "unverified" => Opens::Unproven,
                "foreign" => Opens::Elsewhere,
                "unknown" => Opens::Unknown,
                _ => return None,
            },
            offers,
            more_offers: value["offers_truncated"] == true,
            access: Access::read(&value["access_state"])?,
            access_unknown: value["access_unknown"] == true,
            keys_away: value["custody_route"] == "unresolved",
            account: value["access_subject"].as_str().map(str::to_owned),
            no_holder: value["no_reachable_holder"] == true,
            has: balances(&value["buyer_balances"]),
        })
    }

    /// Who buys what. A purchase belongs to one account and one asset, also when
    /// another one takes the same place in the market.
    pub fn deal(&self) -> String {
        let name = &self.name;
        json!([name.asset(), name.chain, name.kid, self.uri, self.account]).to_string()
    }

    /// Home could not see whether this account has the item, so nothing is
    /// offered for money.
    pub fn unsure(&self) -> bool {
        self.access_unknown && self.account.is_some()
    }

    pub fn purchase(&self, terms: &Terms) -> Value {
        json!({
            "item": self.name.claim(),
            "asset_uri": self.uri,
            "seller": terms.seller,
            "agreed": {"price": terms.price, "pay_token": terms.coin, "quantity": "0x1"},
        })
    }

    /// The rows of the offers while Home holds a purchase on terms of its own:
    /// it can only go on with exactly these, so they keep a row even when the
    /// seller no longer offers them or asks for something else now.
    pub fn offers_with(&self, recorded: Option<&Terms>) -> Vec<Terms> {
        let mut offers = self.offers.clone();
        if let Some(recorded) = recorded {
            match offers
                .iter_mut()
                .find(|offer| offer.seller == recorded.seller)
            {
                None => offers.push(recorded.clone()),
                Some(offer) => *offer = recorded.clone(),
            }
        }
        offers
    }

    pub fn new_terms(&mut self, seller: &str, terms: Option<&Terms>) {
        if let Some(offer) = self.offers.iter_mut().find(|offer| offer.seller == seller) {
            match terms {
                Some(terms) => *offer = terms.clone(),
                None => offer.gone = true,
            }
        }
    }
}

fn balances(value: &Value) -> BTreeMap<String, String> {
    let rows = value.as_array().into_iter().flatten().take(MOST_OFFERS);
    let rows = rows.filter_map(|row| {
        let coin = row["pay_token"].as_str().filter(|coin| is_address(coin))?;
        Some((coin.to_string(), decimal(row["balance"].as_str()?)?))
    });
    rows.collect()
}

/// How far a purchase is while it goes on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Started,
    Allowance,
    Approval,
    /// The person's own wallet got the request, and nobody here knows what
    /// became of it.
    Wallet,
    Chain,
    Access,
}

/// A purchase that goes on: whose turn it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wait {
    pub stage: Stage,
    pub person: bool,
    pub wallet: String,
    /// Home's name for the payment that waits, when the person may have sent it
    /// again in their own wallet with a higher fee.
    pub fee: Option<String>,
}

impl Wait {
    pub fn label(&self) -> &'static str {
        match self.stage {
            Stage::Started => "Buying…",
            Stage::Allowance => "Allowing payment…",
            Stage::Approval => "Approving…",
            Stage::Wallet => "In your wallet…",
            Stage::Chain => "Confirming…",
            Stage::Access => "Almost yours…",
        }
    }

    pub fn note(&self) -> String {
        match (self.person, self.stage) {
            (true, _) if self.wallet.is_empty() => "Approve this purchase in your wallet.".into(),
            (true, _) => format!("Approve this purchase in {}.", self.wallet),
            (_, Stage::Wallet) => NOBODY_KNOWS.into(),
            (_, Stage::Chain) => "Your purchase is being confirmed.".into(),
            (_, Stage::Access) => "Confirming the copy is yours.".into(),
            _ => self.label().into(),
        }
    }
}

/// What Home answered to a purchase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bought {
    /// `None` for an item that this Home listed itself.
    Done(Option<Adoption>),
    Waits(Wait),
    TermsChanged(Option<Terms>),
    InProgress(Option<Terms>),
    /// The person said no in their wallet.
    Declined,
    KeysAway,
    /// Home's answer did not arrive. Nobody knows what became of the press.
    Lost,
    Refused(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adoption {
    Here,
    Elsewhere,
    Later,
    KeysAway,
}

pub const UNREACHABLE: &str = "The market could not be reached. Try again.";
pub const KEYS_AWAY: &str =
    "This item’s pool cannot be reached from this Home yet. Add the pool in Custody.";
pub const NOT_FINISHED: &str = "The purchase did not finish.";
pub const ALREADY_OWNED: &str = "You already own this.";
/// A request, to allow the payment or to pay, and nobody knows whether it was
/// sent. Wallet says the same.
pub const NOBODY_KNOWS: &str = "Your wallet got a request from Home, and nobody knows how it ended. Look in your wallet. If it was a payment and you pay again before you know, you could pay twice. If it was not sent, say so in Wallet under Activity. Until then this purchase stays open.";
pub const DECLINED: &str = "You declined this in your wallet.";
pub const LOST_OFFER: &str = "Home’s answer did not arrive. If you said no in your wallet, Check status asks your wallet again.";
pub const LOST_ITEM: &str = "Home’s answer did not arrive. Look at the item before you buy again.";
pub const LOST_COPY: &str =
    "Home’s answer did not arrive. Library shows whether the copy is there.";
pub const LOST_LINK: &str = "Home’s answer did not arrive. Your items show whether it was added.";

impl Bought {
    pub fn read(answer: &Value, held: bool) -> Self {
        let done = &answer["done"];
        if done.is_object() || held && !answer["done"].is_null() {
            if held {
                return Self::Done(None);
            }
            // A purchase counts as done only when Home names what was bought.
            let named = done["schema"] == "elastos.marketplace.buy-offer-complete/v1"
                && Name::read(&done["item"]).is_some();
            let adoption = match done["adoption"].as_str() {
                Some("adopted") => Some(Adoption::Here),
                Some("foreign") => Some(Adoption::Elsewhere),
                Some("pending") => Some(Adoption::Later),
                Some("custody_elsewhere") => Some(Adoption::KeysAway),
                _ => None,
            };
            return match (named, adoption) {
                (true, Some(adoption)) => Self::Done(Some(adoption)),
                _ => Self::Refused(NOT_FINISHED.into()),
            };
        }
        let refused = &answer["refused"];
        let wallet = &refused["wallet_default"];
        if wallet["schema"] == "elastos.protected-content.wallet-default-unusable/v1" {
            return Self::Refused(no_wallet(
                wallet["chain_namespace"].as_str().unwrap_or_default(),
            ));
        }
        let closed = &refused["approval_closed"];
        if closed["schema"] == "elastos.protected-content.approval-closed/v1"
            && matches!(
                closed["reason"].as_str(),
                Some("approval_rejected" | "approval_expired" | "maybe_sent" | "handoff_expired")
            )
        {
            // `detail` has the reason when `message` only names what was asked.
            let said = Some(text(refused, "detail", 500)).filter(|said| !said.is_empty());
            let said = said.unwrap_or_else(|| text(refused, "message", 500));
            return Self::Refused(if said.is_empty() {
                NOT_FINISHED.into()
            } else {
                said
            });
        }
        let code = refused["code"].as_str().unwrap_or_default();
        if matches!(code, "terms_changed" | "attempt_in_progress") {
            let current = &refused["current"];
            let terms = match (current.is_null(), Terms::read(current)) {
                (true, _) if refused.get("current").is_some() => None,
                (false, Some(terms)) => Some(terms),
                // Terms that cannot be read are nothing to show or to agree to.
                _ => return Self::Refused(NOT_FINISHED.into()),
            };
            return match code {
                "terms_changed" => Self::TermsChanged(terms),
                _ => Self::InProgress(terms),
            };
        }
        match code {
            "own_offer" => return Self::Refused("You can’t buy your own offer.".into()),
            "already_owned" => return Self::Refused(ALREADY_OWNED.into()),
            "asset_mismatch" => {
                return Self::Refused("This listing no longer matches the item.".into())
            }
            "custody_elsewhere" => return Self::KeysAway,
            _ => {}
        }
        if let Some(said) = no_money(code) {
            return Self::Refused(said.into());
        }
        if let Some(progress) = Self::progress(&refused["buy_progress"]) {
            return progress;
        }
        let away = code == "unavailable"
            || code == "library_error"
                && refused["message"] == "Runtime custody purchase is unavailable";
        let detail = refused["detail"].as_str().unwrap_or_default();
        let gas = detail
            .to_ascii_lowercase()
            .contains("insufficient funds for gas");
        Self::Refused(if away && gas {
            no_money("insufficient_gas").unwrap_or(UNREACHABLE).into()
        } else if away {
            UNREACHABLE.into()
        } else {
            NOT_FINISHED.into()
        })
    }

    fn progress(value: &Value) -> Option<Self> {
        if value["schema"] != "elastos.protected-content.buy-progress/v1" {
            return None;
        }
        let stage = match value["stage"].as_str()? {
            "allowance_approval" => Stage::Allowance,
            "purchase_approval" => Stage::Approval,
            "external_wallet_result" => Stage::Wallet,
            "chain_settlement" => Stage::Chain,
            "access_evidence" => Stage::Access,
            "declined" => return Some(Self::Declined),
            _ => return None,
        };
        let goes_on = value["resumable"].as_bool()?;
        let wait = Wait {
            stage,
            person: value["awaits_person"].as_bool()?,
            wallet: cut(
                &outside(value["connector_id"].as_str().unwrap_or_default()),
                100,
            ),
            fee: value["fee_replacement"]["effect_id"]
                .as_str()
                .filter(|id| id.len() <= 200 && id.starts_with("transaction-effect:"))
                .map(str::to_owned),
        };
        Some(match goes_on {
            true => Self::Waits(wait),
            false => Self::Refused(NOT_FINISHED.into()),
        })
    }
}

/// Why the chain or an empty account ended a purchase, and what became of the
/// money.
fn no_money(code: &str) -> Option<&'static str> {
    Some(match code {
        "transaction_reverted" => "The chain refused the payment. Nothing was bought. Press Buy to try again.",
        "allowance_reverted" => "The chain refused the permission to pay. Nothing was bought. Press Buy to try again.",
        "transaction_cannot_land" => "The earlier payment can no longer arrive, because your wallet used its number for another one. Press Buy to make a new request.",
        "insufficient_balance" => "Your wallet does not hold enough for this price. Nothing was bought. Add some, then press Buy again.",
        "insufficient_allowance" => "The chain refused this purchase, because the permission to pay is below the price. Nothing was bought.",
        "insufficient_gas" => "Your wallet needs a little ETH for the fee of the chain. Nothing was bought. Add a small amount, then press Buy again.",
        _ => return None,
    })
}

/// A hash of a payment, as a wallet shows it.
pub fn is_hash(value: &str) -> bool {
    let digits = value.strip_prefix("0x").unwrap_or_default();
    digits.len() == 64 && digits.bytes().all(|ch| ch.is_ascii_hexdigit())
}

fn no_wallet(chain: &str) -> String {
    let name = match chain {
        "eip155:8453" => " for Base".into(),
        "eip155:84532" => " for Base Sepolia".into(),
        "" => String::new(),
        chain => format!(" for {}", cut(&outside(chain), 60)),
    };
    format!("Nothing was paid. Create an address{name} in Wallet, then try again.")
}

/// Why a copy could not be made, by Home's code and never by its text.
pub fn copy_refused(answer: &Value) -> &'static str {
    match answer["refused"]["code"].as_str() {
        Some("no_access") => "This account has no access to this item.",
        Some("access_confirming") => {
            "Your access is still being confirmed on Base. Try again in a few minutes."
        }
        Some("custody_elsewhere") => KEYS_AWAY,
        Some("answer_lost") => LOST_COPY,
        _ => "That copy could not be downloaded.",
    }
}

/// Why there is no listing, for the person who asked for it.
pub fn no_listing(code: &str) -> &'static str {
    match code {
        "asset_mismatch" => "That link doesn’t match this item.",
        "unbound" => "This isn’t an item this market can sell.",
        "not_a_listing" => "That link isn’t a listing.",
        "unavailable" => UNREACHABLE,
        "finalized_unsealed" => {
            "The chain has this item. Its maker is still finishing the listing. Try again later."
        }
        "no_eligible_server" => KEYS_AWAY,
        _ => "That listing could not be loaded.",
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const SELLER: &str = "0x1111111111111111111111111111111111111111";
    pub const COIN: &str = "0x2222222222222222222222222222222222222222";
    pub const FOLDER: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    pub fn ledger(number: u32) -> String {
        format!("0x{number:040x}")
    }

    pub fn held(number: u32, access: &str) -> Value {
        json!({
            "schema": "elastos.library.runtime-custody-listing/v1",
            "mint_id": format!("{number:064x}"), "chain_namespace": "eip155:8453",
            "ledger": ledger(number), "token_id": format!("0x{:x}", number + 1),
            "display_name": format!("film-{number}.mp4"), "mime_type": "video/mp4",
            "codecs": "avc1", "content_kind": "media", "quantity": "0x5", "price": "0xf4240",
            "pay_token": COIN, "seller_address": SELLER, "published_at": 1_790_000_000u64 + u64::from(number),
            "metadata_cid": FOLDER, "access_state": access, "purchase_in_flight": false,
            "listing_uri": format!("elastos://{FOLDER}"),
            "availability": {"status": "last_verified_receipt", "observed_replicas": 2, "required_replicas": 2},
        })
    }

    pub fn listed(number: u32, kind: &str) -> Value {
        json!({
            "ledger": ledger(number), "tokenId": format!("0x{:x}", number + 1),
            "displayName": format!("Item {number}"), "contentCategory": kind, "price": "1000000",
            "payToken": COIN, "sellerAddress": SELLER, "quantity": 3, "views": 0,
            "publishedAt": 1_700_000_000u64 + u64::from(number), "metadataCid": FOLDER,
            "accessState": "available",
        })
    }

    pub fn item(number: u32) -> Value {
        json!({
            "chain_namespace": "eip155:8453", "network": "base", "ledger": ledger(number),
            "token_id": format!("0x{:x}", number + 1), "operative": SELLER,
            "kid": "0x00112233445566778899aabbccddeeff",
        })
    }

    pub fn offer(seller: &str, price: &str) -> Value {
        json!({"seller": seller, "quantity": "0x3", "price": price, "pay_token": COIN, "payment_processor": null})
    }

    pub fn listing(number: u32, access: &str) -> Value {
        json!({
            "schema": "elastos.marketplace.listing/v1", "item": item(number),
            "asset": {"uri": format!("elastos://{FOLDER}"), "title": format!("Item {number}"),
                "description": "A film", "cover_cid": null, "picture": null, "category": "video",
                "mime_type": "video/mp4", "readability": "verified"},
            "offers": [offer(SELLER, "0xf4240")], "access_state": access,
            "access_subject": "0123456789abcdef0123456789abcdef",
            "source": {"start": "item", "read_at_block": "0x1"},
        })
    }

    #[test]
    fn a_link_names_one_folder_and_nothing_else() {
        let folder = |scheme: &str| format!("{scheme}://{FOLDER}");
        assert_eq!(
            link(&format!(" {} ", folder("elastos"))),
            Some(folder("elastos"))
        );
        assert_eq!(
            link(&format!("{}/metadata.json", folder("ipfs"))),
            Some(folder("ipfs"))
        );
        for wrong in [
            String::new(),
            folder("https"),
            format!("{}/metadata.json", folder("elastos")),
            format!("{}/a/b", folder("ipfs")),
            format!("{}/", folder("ipfs")),
            format!("{}?x=1", folder("elastos")),
            "elastos://short".into(),
        ] {
            assert_eq!(link(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_link_of_the_website_names_a_folder_or_an_item_of_the_chain() {
        let uri = |scheme: &str| json!({"token_uri": format!("{scheme}://{FOLDER}")});
        for (typed, wanted) in [
            (
                format!("https://base.ela.city/item/{FOLDER}?ref=1"),
                uri("elastos"),
            ),
            (format!("https://BASE.ela.city/{FOLDER}/"), uri("elastos")),
            (format!("ELASTOS://{FOLDER}/"), uri("elastos")),
            (format!("elastos://{FOLDER}/metadata.json"), uri("elastos")),
            (format!("ipfs://{FOLDER}/metadata.json"), uri("ipfs")),
            (
                format!(
                    "https://base.ela.city/asset/{}/255",
                    ledger(0xabc).to_uppercase().replace("0X", "0x")
                ),
                json!({"item": {"ledger": ledger(0xabc), "token_id": "0xff"}}),
            ),
            (
                format!("https://base.ela.city/{}/0x00FF#x", ledger(1)),
                json!({"item": {"ledger": ledger(1), "token_id": "0xff"}}),
            ),
        ] {
            assert_eq!(start(&typed), Some(wanted), "{typed}");
        }
        for wrong in [
            "".to_string(),
            "https://base.ela.city".into(),
            "https://base.ela.city/".into(),
            format!("https://base.ela.city.example/{FOLDER}"),
            format!("https://example.com/{FOLDER}"),
            format!("http://base.ela.city/{FOLDER}"),
            format!("https://base.ela.city/{}/12x", ledger(1)),
            format!("https://base.ela.city/{}/{}", ledger(1), "9".repeat(78)),
            "elastos://short/".into(),
        ] {
            assert_eq!(start(&wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_price_that_nobody_knows_is_not_zero_and_a_free_item_is_not_sold_out() {
        let read = |price: Value, quantity: u64, state: &str| {
            let mut row = listed(1, "video");
            row["price"] = price;
            row["quantity"] = json!(quantity);
            row["accessState"] = json!(state);
            Item::listed(&row).unwrap()
        };
        for (price, state) in [
            (json!(""), "price_unavailable"),
            (json!("5"), "price_unavailable"),
            (Value::Null, "available"),
            (json!("much"), "available"),
        ] {
            let item = read(price.clone(), 0, state);
            let facts = (item.priced(), item.sold_out(), item.of_channel());
            assert_eq!(facts, (false, false, false), "{price}");
        }
        assert_eq!(read(json!("0xff"), 1, "available").price, "255");
        let free = read(json!("0"), 0, "available");
        assert_eq!((free.sold_out(), free.of_channel()), (false, true));
        assert!(read(json!("5"), 0, "available").sold_out());
    }

    #[test]
    fn a_row_is_read_whole_or_not_at_all() {
        assert_eq!(Item::held(&held(1, "creator")).unwrap().by(), "by you");
        for (field, wrong) in [
            ("mint_id", json!("1")),
            ("ledger", json!("0x1")),
            ("token_id", json!("0x01")),
            ("quantity", json!(5)),
            ("price", json!("1000000")),
            ("access_state", json!("rented")),
            ("content_kind", json!("game")),
            ("display_name", json!("")),
            ("pay_token", json!("USDC")),
            ("purchase_in_flight", json!("no")),
        ] {
            let mut row = held(1, "available");
            row[field] = wrong;
            assert_eq!(Item::held(&row), None, "{field}");
        }
        assert!(Item::listed(&listed(1, "video")).unwrap().mint.is_none());
        let mut row = listed(1, "comic");
        assert_eq!(Item::listed(&row).unwrap().group(), Group::Documents);
        row["ledger"] = json!("somewhere");
        assert_eq!(Item::listed(&row), None);
    }

    #[test]
    fn a_listing_with_terms_that_cannot_be_read_is_none() {
        let read = |change: &dyn Fn(&mut Value)| {
            let mut value = listing(1, "available");
            change(&mut value);
            Listing::read(&value)
        };
        let whole = read(&|_| {}).unwrap();
        let sent = whole.purchase(&whole.offers[0]);
        assert_eq!(
            sent["agreed"],
            json!({"price": "0xf4240", "pay_token": COIN, "quantity": "0x1"})
        );
        assert!(sent["item"].get("operative").is_none());
        assert!(read(&|value| value["offers"][0]["price"] = json!("1")).is_none());
        assert!(read(&|value| value["offers"] = json!(vec![offer(SELLER, "0x1"); 33])).is_none());
        assert!(read(&|value| value["asset"]["uri"] = json!("https://x.y")).is_none());
        assert!(read(&|value| value["asset"]["readability"] = json!("maybe")).is_none());
        // Without a key the purchase goes by the chain's terms alone.
        let bare = read(&|value| value["item"]["kid"] = Value::Null).unwrap();
        assert!(bare.name.copy()["item"].get("kid").is_none());
    }

    #[test]
    fn only_a_named_item_counts_as_bought() {
        let done = |adoption: &str| {
            json!({"done": {"schema": "elastos.marketplace.buy-offer-complete/v1", "item": item(1),
                "asset_uri": format!("elastos://{FOLDER}"), "adoption": adoption}})
        };
        for (word, adoption) in [
            ("adopted", Adoption::Here),
            ("foreign", Adoption::Elsewhere),
            ("pending", Adoption::Later),
            ("custody_elsewhere", Adoption::KeysAway),
        ] {
            assert_eq!(
                Bought::read(&done(word), false),
                Bought::Done(Some(adoption))
            );
        }
        assert_eq!(Bought::read(&json!({"done": {}}), true), Bought::Done(None));
        let failed = Bought::Refused(NOT_FINISHED.into());
        for answer in [
            json!({}),
            json!({"done": {}}),
            done("somehow"),
            json!({"refused": {}}),
            Value::Null,
        ] {
            assert_eq!(Bought::read(&answer, false), failed, "{answer}");
        }
    }

    #[test]
    fn every_refusal_of_a_purchase_says_what_is_true() {
        let read = |refused: Value| Bought::read(&json!({"refused": refused}), false);
        let says = |refused: Value| match read(refused.clone()) {
            Bought::Refused(said) => said,
            other => panic!("{refused}: {other:?}"),
        };
        let progress = |stage: &str, resumable: bool, person: bool| {
            json!({"buy_progress": {"schema": "elastos.protected-content.buy-progress/v1", "stage": stage,
                "resumable": resumable, "awaits_person": person, "connector_id": "MetaMask"}})
        };
        let wait = Wait {
            stage: Stage::Approval,
            person: true,
            wallet: "MetaMask".into(),
            fee: None,
        };
        assert_eq!(wait.note(), "Approve this purchase in MetaMask.");
        assert_eq!(
            read(progress("purchase_approval", true, true)),
            Bought::Waits(wait)
        );
        assert_eq!(read(progress("declined", false, false)), Bought::Declined);
        assert_eq!(
            says(progress("chain_settlement", false, false)),
            NOT_FINISHED
        );
        assert_eq!(says(progress("something", true, false)), NOT_FINISHED);

        let mut sent = progress("chain_settlement", true, false);
        let effect = format!("transaction-effect:sha256:{}", "a".repeat(64));
        sent["buy_progress"]["fee_replacement"] = json!({"effect_id": effect});
        let Bought::Waits(wait) = read(sent) else {
            panic!("it waits for the chain")
        };
        assert_eq!((wait.stage, wait.fee), (Stage::Chain, Some(effect)));
        let Bought::Waits(wait) = read(progress("external_wallet_result", true, false)) else {
            panic!("nobody knows yet, so it goes on")
        };
        assert_eq!(
            (wait.stage, wait.note().as_str()),
            (Stage::Wallet, NOBODY_KNOWS)
        );

        for (code, said) in [
            ("transaction_reverted", "The chain refused the payment."),
            (
                "allowance_reverted",
                "The chain refused the permission to pay.",
            ),
            ("transaction_cannot_land", "can no longer arrive"),
            ("insufficient_balance", "does not hold enough"),
            ("insufficient_allowance", "below the price"),
            ("insufficient_gas", "a little ETH"),
        ] {
            assert!(says(json!({"code": code})).contains(said), "{code}");
        }
        let gas =
            json!({"code": "unavailable", "detail": "node: Insufficient funds for gas * price"});
        assert!(says(gas).contains("a little ETH"));

        let terms = Terms::read(&offer(SELLER, "0x2")).unwrap();
        let changed = json!({"code": "terms_changed", "current": offer(SELLER, "0x2")});
        assert_eq!(read(changed), Bought::TermsChanged(Some(terms.clone())));
        assert_eq!(
            read(json!({"code": "terms_changed", "current": null})),
            Bought::TermsChanged(None)
        );
        assert_eq!(says(json!({"code": "terms_changed"})), NOT_FINISHED);
        assert_eq!(
            says(json!({"code": "terms_changed", "current": {"price": "0x1"}})),
            NOT_FINISHED
        );
        let running = json!({"code": "attempt_in_progress", "current": offer(SELLER, "0x2")});
        assert_eq!(read(running), Bought::InProgress(Some(terms)));

        assert_eq!(read(json!({"code": "custody_elsewhere"})), Bought::KeysAway);
        assert_eq!(
            says(json!({"code": "own_offer"})),
            "You can’t buy your own offer."
        );
        assert_eq!(
            says(json!({"code": "already_owned"})),
            "You already own this."
        );
        assert_eq!(says(json!({"code": "unavailable"})), UNREACHABLE);
        let away =
            json!({"code": "library_error", "message": "Runtime custody purchase is unavailable"});
        assert_eq!(says(away), UNREACHABLE);
        let wallet = json!({"wallet_default": {"schema": "elastos.protected-content.wallet-default-unusable/v1",
            "reason": "none", "chain_namespace": "eip155:8453"}});
        assert_eq!(
            says(wallet),
            "Nothing was paid. Create an address for Base in Wallet, then try again."
        );
        let closed = json!({"approval_closed": {"schema": "elastos.protected-content.approval-closed/v1",
            "reason": "handoff_expired"}, "message": "This request ended. Buy again."});
        assert_eq!(says(closed), "This request ended. Buy again.");
        for reason in ["approval_rejected", "approval_expired"] {
            let closed = json!({"approval_closed": {"schema": "elastos.protected-content.approval-closed/v1",
                "reason": reason}, "message": "Purchase", "detail": "What became of it."});
            assert_eq!(says(closed), "What became of it.");
        }
        let expired = json!({"approval_closed": {"schema": "elastos.protected-content.approval-closed/v1",
            "reason": "approval_expired"}, "detail": "This request expired before you answered it.",
            "message": "This request ended. Buy again."});
        assert_eq!(
            says(expired),
            "This request expired before you answered it."
        );
        let sent = json!({"approval_closed": {"schema": "elastos.protected-content.approval-closed/v1",
            "reason": "maybe_sent"}, "message": "It may already have been sent. Check your wallet."});
        assert_eq!(
            says(sent),
            "It may already have been sent. Check your wallet."
        );
    }

    #[test]
    fn a_recorded_purchase_keeps_its_row() {
        let mut listing = Listing::read(&listing(1, "available")).unwrap();
        let other = Terms {
            seller: ledger(9),
            ..listing.offers[0].clone()
        };
        assert_eq!(listing.offers_with(None).len(), 1);
        assert_eq!(listing.offers_with(Some(&other)).len(), 2);
        listing.new_terms(SELLER, None);
        assert!(listing.offers_with(None)[0].gone);
        let again = Terms {
            gone: false,
            ..listing.offers[0].clone()
        };
        assert!(!listing.offers_with(Some(&again))[0].gone);
        // The seller asks for more now. The purchase goes on at its own price.
        let dearer = Terms::read(&offer(SELLER, "0xffff")).unwrap();
        listing.new_terms(SELLER, Some(&dearer));
        assert_eq!(listing.offers_with(None)[0].price(), "65535");
        assert_eq!(listing.offers_with(Some(&again))[0].price(), "1000000");
    }
}
