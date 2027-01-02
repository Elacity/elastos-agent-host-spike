//! News: what is new in Inbox, the notice at the edge, and the list under the
//! clock, which forgets nothing that came while Home was open.
use crate::scene::{short, theirs};
use elastos_home_desk::{Asker, Asks, Facts, NewsFact, NewsKind};
use std::collections::BTreeMap;

const MOST: usize = 50;
/// What was cleared is remembered for as many as Home names at once.
const MOST_CLEARED: usize = 1_000;
pub const TOAST_MS: u32 = 12_000;
const SETUP: &str = "home-setup:profile-and-recovery";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    kind: NewsKind,
    pub title: String,
    pub text: String,
    /// 0: no time is known, and none is shown.
    pub at_ms: u64,
}

/// Where a press on an item leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    Setup,
    Wallet,
    Inbox,
    /// The chat of a friend, by its ticket.
    Chat(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: String,
    pub title: String,
    pub text: String,
    pub button: &'static str,
    /// The chat that it opens, or 0.
    pub start: u64,
}

#[derive(Default)]
pub struct News {
    /// What has no time first, then the newest.
    items: Vec<Item>,
    /// Cleared items by their id, with the time they had. Home goes on naming
    /// them until Inbox settles them.
    cleared: BTreeMap<String, u64>,
    /// The notices that were possible when it was last looked at, so that
    /// nothing is new twice.
    seen: Vec<String>,
    pub toast: Option<Notice>,
}

/// Home's own words for a request. Its text is partly written by apps, pages
/// and other people, so it is shown in Inbox and not here.
fn request_title(kind: NewsKind) -> Option<&'static str> {
    Some(match kind {
        // Community asks at its own door.
        NewsKind::Plain | NewsKind::Community | NewsKind::Friend => return None,
        NewsKind::Wallet => say!("home-desk.wallet_approval_request"),
        NewsKind::Right => say!("home-desk.permission_request"),
        NewsKind::Inspect => say!("home-desk.request_to_look_inside_an_app"),
        NewsKind::Web => say!("home-desk.web_access_request"),
        NewsKind::HostedModel => say!("home-desk.hosted_model_access_request"),
        NewsKind::Contact => say!("home-desk.contact_request"),
        NewsKind::Room => say!("home-desk.room_access_request"),
        NewsKind::Service => say!("home-desk.service_access_request"),
        NewsKind::Update => say!("home-desk.new_version_of_an_app"),
    })
}

/// Who asks in Wallet, and for what. Both are Home's own words: the name of a
/// website is shown by Inbox and Wallet alone.
fn wallet_words(news: &NewsFact) -> Option<(&'static str, &'static str)> {
    let title = match news.asker {
        Asker::Unknown => return None,
        Asker::Browser => say!("home-desk.a_site_in_browser_asks"),
        Asker::Marketplace => say!("home-desk.marketplace_asks"),
        Asker::Creator => say!("home-desk.creator_asks"),
    };
    let text = match news.asks {
        Asks::Unknown => return None,
        Asks::Address => say!("home-desk.to_see_your_wallet_address_it_waits_for_your"),
        Asks::Message => say!("home-desk.to_sign_a_message_it_waits_for_your_answer_in"),
        Asks::Data => say!("home-desk.to_sign_data_it_waits_for_your_answer_in"),
        Asks::Payment => say!("home-desk.to_send_a_payment_it_waits_for_your_answer_in"),
        Asks::Allowance => say!("home-desk.to_allow_a_payment_it_waits_for_your_answer"),
        Asks::Sale => say!("home-desk.to_put_something_up_for_sale_it_waits_for"),
        Asks::Instruction => {
            say!("home-desk.to_send_an_instruction_to_a_contract_it_waits")
        }
        Asks::Transaction => {
            say!("home-desk.to_confirm_a_transaction_your_wallet_shows_if")
        }
    };
    Some((title, text))
}

/// A request that waits. What stands in the window of its app is no news.
fn request(news: &NewsFact) -> Option<Notice> {
    let title = request_title(news.kind)?;
    if news.read || news.here {
        return None;
    }
    let (title, text) = if news.answers {
        let wallet = (news.kind == NewsKind::Wallet).then(|| wallet_words(news));
        let waits = match news.kind {
            NewsKind::Update => say!("home-desk.you_can_update_it_in_inbox"),
            _ => say!("home-desk.a_request_waits_for_your_answer_in_inbox"),
        };
        let plain = (title, waits);
        wallet.flatten().unwrap_or(plain)
    } else if news.kind == NewsKind::Right {
        (
            say!("home-desk.waiting_for_the_owner"),
            say!("home-desk.an_app_asks_for_something_that_the_owner_of"),
        )
    } else {
        return None;
    };
    Some(Notice {
        id: news.id.clone(),
        title: title.into(),
        text: text.into(),
        button: say!("home-desk.review"),
        start: 0,
    })
}

/// A friend wrote. The name is that of an accepted contact, the words stay in
/// Chat. Each message is a notice of its own, also the next one in a chat.
fn message(news: &NewsFact) -> Option<Notice> {
    let unread = news.kind == NewsKind::Friend && !news.read && news.start != 0;
    unread.then(|| Notice {
        id: format!("{}@{}", news.id, news.at_ms),
        title: theirs(&short(&news.title, 200)),
        text: String::new(),
        button: say!("home-desk.open"),
        start: news.start,
    })
}

/// What else is on the screen, for the notice.
pub struct Around {
    pub first: bool,
    /// The person reads Chat now, which shows the message itself.
    pub chat_in_front: bool,
    pub inbox: bool,
}

impl News {
    /// Takes the news of new facts. True when a notice came up, which makes a
    /// sound.
    pub fn take(&mut self, facts: &Facts, around: Around) -> bool {
        for new in &facts.news {
            // A chat keeps one entry: a new message gives it a newer time, and
            // it is news again, also after Clear.
            let before = self.items.iter().position(|item| item.id == new.id);
            let last = before
                .map(|at| self.items[at].at_ms)
                .or_else(|| self.cleared.get(&new.id).copied());
            if last.is_some_and(|last| new.at_ms <= last) {
                continue;
            }
            if let Some(at) = before {
                self.items.remove(at);
            }
            self.items.push(Item {
                id: new.id.clone(),
                kind: new.kind,
                title: theirs(&new.title),
                text: theirs(&new.text),
                at_ms: new.at_ms,
            });
        }
        self.in_order();

        let with_time = |notice: fn(&NewsFact) -> Option<Notice>| -> Vec<(u64, Notice)> {
            let news = facts.news.iter();
            news.filter_map(|news| Some((news.at_ms, notice(news)?)))
                .collect()
        };
        let (requests, messages) = (with_time(request), with_time(message));
        let waits = || {
            requests
                .iter()
                .chain(&messages)
                .map(|(_, notice)| &notice.id)
        };
        // An answered request and a message that was read take their notice along.
        if let Some(toast) = &self.toast {
            if !waits().any(|id| *id == toast.id) {
                self.toast = None;
            }
        }
        let seen = std::mem::replace(&mut self.seen, waits().cloned().collect());
        // What waited before Home was opened is in the badge, not at the edge.
        if around.first || !around.inbox || facts.look.focus {
            return false;
        }
        let newest = |of: &[(u64, Notice)]| {
            let new = of.iter().filter(|(_, notice)| !seen.contains(&notice.id));
            new.max_by_key(|(at, _)| *at)
                .map(|(_, notice)| notice.clone())
        };
        let mut next = newest(&requests);
        // A request that waits for an answer is not covered by a message.
        let covered = self.toast.as_ref().is_some_and(|toast| toast.start == 0);
        if next.is_none() && !covered && !facts.quiet && !around.chat_in_front {
            next = newest(&messages);
        }
        let Some(next) = next else { return false };
        self.toast = Some(next);
        true
    }

    fn in_order(&mut self) {
        self.items.sort_by_key(|item| {
            let known = item.at_ms > 0;
            (known, std::cmp::Reverse(item.at_ms))
        });
        self.items.truncate(MOST);
    }

    /// The reminder of what setup lacks, or nothing when it is done.
    pub fn remind(&mut self, words: Option<(&str, &str)>) {
        self.items.retain(|item| item.id != SETUP);
        match words {
            None => {
                self.cleared.remove(SETUP);
            }
            Some((title, text)) if !self.cleared.contains_key(SETUP) => {
                self.items.push(Item {
                    id: SETUP.into(),
                    kind: NewsKind::Plain,
                    title: title.into(),
                    text: text.into(),
                    at_ms: 0,
                });
                self.in_order();
            }
            Some(_) => {}
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Only this list. What waits in Inbox goes on waiting there.
    pub fn clear(&mut self) {
        for item in self.items.drain(..) {
            self.cleared.insert(item.id, item.at_ms);
        }
        while self.cleared.len() > MOST_CLEARED {
            let oldest = self.cleared.iter().min_by_key(|(_, at)| **at);
            let Some(id) = oldest.map(|(id, _)| id.clone()) else {
                return;
            };
            self.cleared.remove(&id);
        }
    }

    pub fn goes_to(&self, id: &str, facts: Option<&Facts>) -> Option<Goes> {
        let item = self.items.iter().find(|item| item.id == id)?;
        let news = facts.and_then(|facts| facts.news.iter().find(|news| news.id == id));
        let chat = news.filter(|news| news.kind == NewsKind::Friend && news.start != 0);
        Some(if item.id == SETUP {
            Goes::Setup
        } else if item.kind == NewsKind::Wallet {
            Goes::Wallet
        } else if let Some(news) = chat {
            Goes::Chat(news.start)
        } else {
            Goes::Inbox
        })
    }

    pub fn passed(&mut self, id: &str) {
        if self.toast.as_ref().is_some_and(|toast| toast.id == id) {
            self.toast = None;
        }
    }
}

/// Unread news of an app. Inbox and Wallet have their own numbers.
pub fn unread_of(facts: &Facts, app: &str) -> usize {
    if app == "inbox" || app == "wallet" {
        return 0;
    }
    let unread = |news: &&NewsFact| !news.read && news.app == app;
    facts.news.iter().filter(unread).count()
}

pub fn badge(count: usize) -> String {
    match count {
        0 => String::new(),
        1..=99 => count.to_string(),
        _ => "99+".into(),
    }
}
