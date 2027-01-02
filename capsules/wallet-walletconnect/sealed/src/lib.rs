//! WalletConnect's screen. Home owns the connection, picture and questions.
#[macro_use]
mod words_en;
mod screen;
#[cfg(test)]
mod tests;

use elastos_capsule_os::v3::{Answer, App, Event, Happening, Home, Screen, Service, Why};
use serde::Deserialize;
use serde_json::{json, Value};

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(Program);

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Stage {
    None,
    Code,
    Settling,
    Connected,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Line {
    Open,
    Closed,
}

#[derive(Deserialize, PartialEq)]
struct Account {
    address: String,
    chain_namespace: String,
    can_sign: bool,
}

impl Account {
    fn link(&self) -> Option<Value> {
        let chain_id = self
            .chain_namespace
            .strip_prefix("eip155:")?
            .parse::<u64>()
            .ok()?;
        self.can_sign
            .then(|| json!({"address":self.address,"chain_id":chain_id}))
    }
}

#[derive(Deserialize)]
struct Asked {
    kind: String,
    state: String,
    request_id: Option<String>,
    transaction_hash: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct News {
    number: u64,
    what: String,
    request_id: Option<String>,
    transaction_hash: Option<String>,
}

/// Only the presentation fields of Home's reply. In particular, a raw code
/// in a successful reply is not part of this contract.
#[derive(Deserialize)]
struct View {
    schema: String,
    error: Option<String>,
    stage: Stage,
    until: Option<u64>,
    code_id: Option<String>,
    picture: Option<String>,
    phone: Option<String>,
    line: Line,
    accounts: Vec<Account>,
    asked: Vec<Asked>,
    news: Vec<News>,
}

#[derive(Deserialize)]
struct Error {
    #[serde(alias = "error")]
    code: String,
    permission: Option<String>,
}

/// What the person can do while WalletConnect is off.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    Ask,
    Admin,
    Cleanup,
}

enum LocalCode {
    Requested,
    Cleared,
}

#[derive(Default)]
pub struct Program {
    view: Option<View>,
    error: Option<&'static str>,
    permission: Option<Permission>,
    unreadable: bool,
    own_code: Option<LocalCode>,
    payment: bool,
    link_base: usize,
    last_news: Option<Vec<News>>,
    history_until: u64,
    news: Vec<News>,
    request: Option<String>,
    hidden: bool,
    shown: bool,
    /// "Connect" in Wallet was pressed for this window.
    start: bool,
    next_read: u64,
    /// The rights that Home gave this run: to read, and to change.
    holds: [bool; 2],
}

const RIGHT: &str = "elastos://home/wallet";
const READ: &str = "phone-state";
const CONNECT: &str = "phone-connect";
const PERMISSION: &str = "phone-permission";
const OFF: &str = "walletconnect_internet_off";
const END: &str = "phone-disconnect";
const REVIEW: &str = "phone-review";
const LINK: &str = "phone-link";

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

fn request_id(id: &str) -> bool {
    identifier(id.strip_prefix("wallet-request:").unwrap_or(id))
}

impl Program {
    fn can_connect(&self) -> bool {
        self.permission == Some(Permission::Ask)
            || self
                .view
                .as_ref()
                .is_some_and(|v| matches!(v.stage, Stage::None | Stage::Code))
    }
    fn idle(&self) -> bool {
        self.view.as_ref().is_some_and(|v| v.stage == Stage::None)
    }
    fn can_end(&self) -> bool {
        self.unreadable || self.view.as_ref().is_some_and(|v| v.stage != Stage::None)
    }
    fn review(&self) -> Option<&str> {
        let v = self.view.as_ref()?;
        let id = self.request.as_deref()?;
        (v.stage == Stage::Connected
            && !v.asked.iter().any(|q| q.request_id.as_deref() == Some(id)))
        .then_some(id)
    }
    fn command(&mut self, event: &Event) -> Option<(&'static str, Value)> {
        if let Event::Started(start) = event {
            // A start value selects a request. Only Home supplies its contents.
            let start = serde_json::from_slice::<Value>(start).unwrap_or_default();
            self.start = start == json!({"start": "1"});
            self.request = start["request_id"]
                .as_str()
                .filter(|id| request_id(id))
                .map(str::to_owned);
            self.hidden = false;
            return Some((READ, json!({})));
        }
        if matches!(event, Event::GrantEnded(_)) {
            // Nobody sees a hidden window, also without the right.
            *self = Self {
                hidden: self.hidden,
                ..Self::default()
            };
            self.fail("");
            return None;
        }
        match event.what()? {
            Happening::WindowHidden => {
                self.hidden = true;
                self.shown = false;
                self.start = false;
                if self.view.as_mut().and_then(|v| v.picture.take()).is_some() {
                    self.own_code = Some(LocalCode::Cleared);
                }
                None
            }
            Happening::WindowClosed => {
                self.shown = false;
                self.start = false;
                None
            }
            Happening::WindowShown(_) => {
                self.hidden = false;
                self.shown = true;
                Some((READ, json!({})))
            }
            Happening::ServiceChanged(name) if name == "wallet" && !self.hidden => {
                Some((READ, json!({})))
            }
            Happening::Pressed(id) if !self.hidden => match id.as_str() {
                "refresh" => Some((READ, json!({}))),
                "connect" if self.permission == Some(Permission::Ask) => {
                    Some((PERMISSION, json!({})))
                }
                "connect" if self.can_connect() => Some((CONNECT, json!({}))),
                "disconnect" if self.can_end() => Some((END, json!({}))),
                "review" => Some((REVIEW, json!({"request_id":self.review()?}))),
                _ => {
                    let i = id.strip_prefix("link-")?.parse::<usize>().ok()?;
                    let i = i.checked_sub(self.link_base)?;
                    let v = self.view.as_ref()?;
                    if v.stage != Stage::Connected {
                        return None;
                    }
                    Some((LINK, v.accounts.get(i)?.link()?))
                }
            },
            _ => None,
        }
    }

    fn set_view(&mut self, next: Option<View>) {
        // Retire the old buttons before a queued press can select a different address.
        if let Some(old) = &self.view {
            if next.as_ref().is_none_or(|v| v.accounts != old.accounts) {
                self.link_base += old.accounts.len();
            }
        }
        self.view = next;
    }

    fn fail(&mut self, code: &str) {
        self.set_view(None);
        self.permission = None;
        self.unreadable = code == "phone_unreadable";
        self.error = Some(screen::problem(code));
    }

    fn answer(&mut self, op: &str, reply: &str, refresh: bool) {
        // A complete view can also carry a raw code. Only Home draws it.
        let Ok(mut v) = serde_json::from_str::<View>(reply) else {
            let error = serde_json::from_str::<Error>(reply).ok();
            self.fail(error.as_ref().map_or("", |e| e.code.as_str()));
            let off = error.filter(|e| e.code == OFF);
            self.permission = match off.and_then(|e| e.permission).as_deref() {
                Some("ask") => Some(Permission::Ask),
                Some("admin") => Some(Permission::Admin),
                Some("cleanup") => Some(Permission::Cleanup),
                _ => None,
            };
            return;
        };
        if let Some(error) = &v.error {
            return self.fail(error);
        }
        if v.schema != "elastos.wallet.phone/v1"
            || v.asked.len() > 32
            || v.news.len() > 16
            || v.accounts.len() > 256
            || (v.stage != Stage::None && v.until.is_none())
        {
            return self.fail("");
        }
        // A GET cannot introduce a picture. The expiry is in whole seconds,
        // so two codes can have the same expiry. Compare both fields.
        let same_code = self.view.as_ref().is_some_and(|old| {
            old.stage == Stage::Code && old.until == v.until && old.code_id == v.code_id
        });
        v.picture = if v.stage != Stage::Code || !v.code_id.as_deref().is_some_and(identifier) {
            self.own_code = None;
            None
        } else if op == CONNECT {
            self.own_code = Some(LocalCode::Requested);
            v.picture
                .take()
                .filter(|name| name.strip_prefix("walletconnect/").is_some_and(identifier))
        } else if same_code {
            self.view.as_mut().and_then(|old| old.picture.take())
        } else {
            self.own_code = None;
            None
        };
        self.payment = v.asked.iter().any(|q| q.kind == "payment");
        if op == REVIEW
            || v.asked
                .iter()
                .any(|q| q.request_id.is_some() && q.request_id == self.request)
            || v.news
                .iter()
                .any(|n| n.request_id.is_some() && n.request_id == self.request)
        {
            self.request = None;
        }
        self.updates(std::mem::take(&mut v.news), refresh || op != READ);
        self.set_view(Some(v));
        self.error = None;
        self.permission = None;
        self.unreadable = false;
    }

    fn updates(&mut self, items: Vec<News>, clear: bool) {
        // Home returns up to 16 saved updates. Two records can reach the
        // same number between reads, but an existing update cannot change.
        let previous = self.last_news.as_deref().unwrap_or_default();
        let highest = |news: &[News]| news.iter().map(|n| n.number).max().unwrap_or(0);
        let mut last = highest(previous);
        let newest = highest(&items);
        if self.last_news.is_none() {
            self.history_until = newest;
        }
        let restarted = newest < last
            || items.iter().any(|n| {
                previous
                    .iter()
                    .any(|old| old.number == n.number && old != n)
            });
        if restarted {
            self.history_until = 0;
            last = 0;
        }
        if restarted || clear {
            self.news.clear();
        }
        for item in &items {
            if item.number > last {
                last = item.number;
                self.news.push(item.clone());
            }
        }
        self.news.drain(..self.news.len().saturating_sub(16));
        self.last_news = Some(items);
    }

    /// One call of Home's service. Home answers it only for a run that asked
    /// for the right before. A right that was refused is asked for again with
    /// the next call.
    async fn ask<H: Home>(&mut self, home: &H, operation: &str, params: &str) -> Answer<String> {
        let (at, action, why) = match operation {
            READ => (0, "read", say!("wallet-walletconnect.screen_right_read")),
            _ => (1, "write", say!("wallet-walletconnect.screen_right_write")),
        };
        if !self.holds[at] {
            home.allow(RIGHT, action, why).await?;
            self.holds[at] = true;
        }
        let answer = home.ask(Service::Wallet, operation, params).await;
        // Home took the right back, and the news of that is still on its way.
        if matches!(&answer, Err(refused) if refused.why == Why::Denied) {
            self.holds[at] = false;
        }
        answer
    }

    async fn call<H: Home>(&mut self, home: &H, operation: &str, params: Value, refresh: bool) {
        // Home's service supplies the projection in README.md.
        let params = params.to_string();
        match self.ask(home, operation, &params).await {
            Ok(reply) => self.answer(operation, &reply, refresh),
            Err(_) => self.fail(""),
        }
        self.next_read = home.now().saturating_add(2000);
    }

    /// Home asks for the permission. After a yes the connection begins.
    async fn permit<H: Home>(&mut self, home: &H) {
        match self.ask(home, PERMISSION, "{}").await {
            Ok(reply) => self.answer(PERMISSION, &reply, true),
            // A no leaves WalletConnect off, and the screen says so again.
            Err(_) => return self.call(home, READ, json!({}), false).await,
        }
        self.next_read = home.now().saturating_add(2000);
        if self.idle() {
            self.call(home, CONNECT, json!({}), false).await;
        }
    }

    /// Goes on with the press in Wallet once this window is in front. A
    /// connection that stands is left as it is.
    async fn begin<H: Home>(&mut self, home: &H) {
        if !self.shown || !std::mem::take(&mut self.start) {
            return;
        }
        if self.permission == Some(Permission::Ask) {
            self.permit(home).await;
        } else if self.idle() {
            self.call(home, CONNECT, json!({}), false).await;
        }
    }
}

impl App for Program {
    fn screen(&self, _: u32, page: &mut Screen) {
        self.draw(page);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        if event.pressed().is_some() {
            self.start = false;
        }
        match self.command(&event) {
            Some((PERMISSION, _)) => self.permit(home).await,
            Some((op, params)) => {
                self.call(home, op, params, event.pressed() == Some("refresh"))
                    .await;
                self.begin(home).await;
            }
            None => {}
        }
        Ok(())
    }

    fn wakes_in(&self) -> Option<u64> {
        if self.hidden || self.error.is_some() {
            None
        } else if self.view.is_none() {
            Some(0)
        } else {
            Some(2000)
        }
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        if !self.hidden && self.error.is_none() && home.now() >= self.next_read {
            self.call(home, READ, json!({}), false).await;
        }
        Ok(())
    }
}
