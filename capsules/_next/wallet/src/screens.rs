//! The screens. Each is made whole from what Wallet knows now.

use elastos_frame_rules::v3::{
    check_screen, Arrangement, Element, FieldKind, MomentLook, Row, RowButton, Size, Span,
    TextRole, Tone, MAX_ELEMENTS, MAX_ELEMENT_TEXT, MAX_NOTE,
};

use crate::app::{
    coin_on, purpose, Choice, Kind, Lead, Look, Payment, Prepared, Problem, Seen, Sheet, Tab,
    Wallet,
};
use crate::asked::Way;
use crate::data::{count_addresses, Address, Asset, Line, Method, Part, Request, Review};
use crate::lists::List;
use crate::page::{
    badge, exact, plain, quiet, strong, time, Line as Field, List as Rows, Page, DANGER, LINE,
    PLAIN, PRIMARY, QUIET,
};
use crate::text::{self, chain_name, is_evm, short, Currency, HIDDEN, NOTHING_YET};

mod balances;

/// The elements and the bytes that a screen keeps for its buttons and headings
/// beside what is signed, and the most bytes of a long text in one element.
const BESIDE_ELEMENTS: usize = 100;
const BESIDE_BYTES: usize = 12 * 1024;
const PIECE: usize = MAX_ELEMENT_TEXT - 1_024;
/// The longest name of an address that Home keeps, in bytes.
const MOST_NAME: u32 = 80;

const EVM_COINS: &str = "At this address Wallet shows only ELA on Elastos Smart Chain and ETH on \
Base. Other coins can arrive here, but Wallet cannot show or send them.";
const BITCOIN_STAYS: &str = "Home can receive and show Bitcoin. It cannot send it yet.";
const NOT_LOST: &str = "Wallet could not read your addresses. They are not lost.";

impl Review {
    /// Whether one screen holds all of it, as Home itself measures a screen. A
    /// part of it would be no review.
    pub fn fits(&self) -> bool {
        let clean = |text: &str| !text.chars().any(|it| it.is_control() && it != '\n');
        let whole = |part: &Part| match part {
            Part::Heading(text) | Part::Note(text) | Part::Long(text) => clean(text),
            Part::Warning(text) => clean(text) && text.len() <= MAX_NOTE,
            Part::Facts(facts) => facts
                .iter()
                .all(|fact| clean(&fact.label) && clean(&fact.value)),
        };
        let mut page = Page::default();
        review(&mut page, self);
        page.words("beside", " ".repeat(BESIDE_BYTES));
        let screen = page.elements();
        !self.parts.is_empty()
            && self.parts.iter().all(whole)
            && screen.len() <= MAX_ELEMENTS - BESIDE_ELEMENTS
            && check_screen(&screen).is_ok()
    }
}

fn review(page: &mut Page, review: &Review) {
    page.named_group("review", "What you sign", Arrangement::Section, |page| {
        for (at, part) in review.parts.iter().enumerate() {
            let id = format!("review.{at}");
            match part {
                Part::Heading(text) => whole(page, &id, text, |page, id, text| {
                    page.heading(id, 3, text);
                }),
                Part::Warning(text) => page.status(&id, text, Tone::Warning),
                Part::Note(text) => whole(page, &id, text, |page, id, text| {
                    page.words(id, text);
                }),
                Part::Facts(facts) => page.group(&id, Arrangement::Column, |page| {
                    for (row, fact) in facts.iter().enumerate() {
                        let id = format!("review.{at}.{row}");
                        let label = format!("{}: ", fact.label);
                        if label.len() + fact.value.len() <= MAX_ELEMENT_TEXT {
                            let value = match fact.when {
                                Some(seconds) => time("", seconds, MomentLook::DayAndClock),
                                None => plain(fact.value.as_str()),
                            };
                            page.text(id, TextRole::Paragraph, vec![strong(label), value]);
                            continue;
                        }
                        whole(page, &id, &label, |page, id, text| {
                            page.text(id, TextRole::Paragraph, vec![strong(text)]);
                        });
                        long(page, &format!("{id}.value"), &fact.value);
                    }
                }),
                Part::Long(text) => long(page, &id, text),
            }
        }
    });
}

/// A long text in a frame of its own.
fn long(page: &mut Page, id: &str, text: &str) {
    page.group(id, Arrangement::Card, |page| {
        for (piece, text) in pieces(text).enumerate() {
            let id = format!("{id}.{piece}");
            page.text(id, TextRole::Paragraph, vec![exact(text)]);
        }
    });
}

/// The whole text, in as many elements as it needs. The first one has the id.
fn whole(page: &mut Page, id: &str, text: &str, draw: impl Fn(&mut Page, String, &str)) {
    for (piece, text) in pieces(text).enumerate() {
        let id = match piece {
            0 => id.to_string(),
            _ => format!("{id}.{piece}"),
        };
        draw(page, id, text);
    }
}

/// The whole text in pieces that one element holds.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut left = Some(text);
    std::iter::from_fn(move || {
        let text = left?;
        if text.len() <= PIECE {
            left = None;
            return Some(text);
        }
        let mut end = PIECE;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        left = Some(&text[end..]);
        Some(&text[..end])
    })
}

impl Wallet {
    pub fn screen(&self) -> Vec<Element> {
        let mut page = Page::default();
        // Under a page that lies in front nobody would read it.
        let over = self.sheet != Sheet::None;
        if !self.said.0.is_empty() && !over {
            page.status("said", self.said.0.as_str(), self.said.1);
        }
        if let Some((_, name)) = &self.asker {
            page.button("asker", format!("Back to {name}"), PRIMARY.icon("back"));
        }
        match &self.look {
            Some(Look::Asked(request)) => self.asked(&mut page, request),
            Some(Look::Paying(payment, state)) => self.paying(&mut page, payment, state),
            None => self.main(&mut page),
        }
        self.sheet(&mut page);
        self.told(&mut page);
        page.elements()
    }

    /// What the last thing led to, in the page where the person is.
    fn said_here(&self, page: &mut Page) {
        if !self.said.0.is_empty() {
            page.status("said.here", self.said.0.as_str(), self.said.1);
        }
    }

    /// What has to be read stands over everything else. All of it goes when the
    /// person closes it, and nothing below changes with it.
    fn told(&self, page: &mut Page) {
        let Some(first) = self.told.first() else {
            return;
        };
        let one = self.told.len() == 1;
        let title = if one {
            first.title.as_str()
        } else {
            "Read this"
        };
        page.dialog("told", title, ("", true), "Done", false, |page| {
            for (at, told) in self.told.iter().enumerate() {
                if !one {
                    page.heading(format!("told.{at}.title"), 3, told.title.as_str());
                }
                page.words(format!("told.{at}.text"), told.text.as_str());
                if !told.hash.is_empty() {
                    hash(page, &format!("told.{at}.hash"), &told.hash);
                }
            }
            let leads = |lead: Lead| self.told.iter().any(|told| told.lead == lead);
            if leads(Lead::Kit) {
                page.button("kit", "Open This Home", PRIMARY.icon("open"));
            }
            if leads(Lead::Activity) {
                page.button("activity", "Open Activity", PRIMARY.icon("list"));
            }
        });
    }

    fn main(&self, page: &mut Page) {
        if !self.trouble.is_empty() {
            page.status("trouble", self.trouble.as_str(), Tone::Bad);
            page.button("refresh", "Try again", PLAIN.icon("refresh"));
        } else if !self.known {
            page.status("loading", "Loading your wallet", Tone::Neutral);
        }
        page.tabs("pages", "Wallet", self.tab.id(), |page| {
            page.tab(Tab::Wallet.id(), "Balance", None, |page| {
                self.wallet_page(page)
            });
            let count = self.waiting.len();
            let waiting = (count > 0).then(|| {
                badge(
                    if count > 9 {
                        "9+".to_string()
                    } else {
                        count.to_string()
                    },
                    Tone::Accent,
                )
            });
            page.tab(Tab::Activity.id(), "Activity", waiting, |page| {
                page.heading("activity.title", 1, "Activity");
                if self.requests_unread {
                    page.status(
                        "activity.unread",
                        "Wallet could not load Activity. Try again before you send or approve anything.",
                        Tone::Bad,
                    );
                    page.button("refresh.activity", "Try again", PLAIN.icon("refresh"));
                }
                let empty = match (self.known, self.requests_unread) {
                    (false, false) => "Loading.",
                    (_, true) => "What was here before is not lost.",
                    (true, false) => "No wallet activity yet.",
                };
                self.list(page, List::Activity, "Activity", empty);
            });
            page.tab(Tab::Signers.id(), "Wallets", None, |page| {
                self.signers_page(page)
            });
            page.tab(Tab::Settings.id(), "Settings", None, |page| {
                self.settings_page(page)
            });
        });
    }

    /// A list, or the words that stand in its place. It stands on the page
    /// itself, where Home gives it the room of its rows.
    fn list(&self, page: &mut Page, list: List, label: &str, empty: &str) {
        if self.length(list) == 0 {
            page.words(format!("{}.none", list.id()), empty);
            return;
        }
        let opens = matches!(
            list,
            List::Waiting | List::Activity | List::SendFrom | List::Addresses
        );
        let chosen = (list == List::Addresses)
            .then(|| self.shown().map(|it| it.key.clone()).unwrap_or_default());
        let place = |key: &str| {
            let found = match list {
                List::Addresses => self.all.iter().position(|it| it.key == key),
                List::Signers(method) => {
                    let lines = self.lines.iter().filter(|line| line.method == method);
                    lines.into_iter().position(|line| line.key == key)
                }
                _ => None,
            };
            found.map(|at| at as u32)
        };
        let show = self
            .arrived
            .as_ref()
            .filter(|(arrived, _, version)| {
                *arrived == list && *version == self.lists.version(list)
            })
            .and_then(|(_, key, _)| place(key))
            .filter(|at| *at < self.length(list));
        page.list(
            list.id(),
            Rows {
                label,
                version: self.lists.version(list),
                total: self.length(list),
                empty,
                opens,
                menu: (list == List::Addresses && !self.all.is_empty()).then_some("address.menu"),
                chosen,
                show,
            },
        );
    }

    // -- the first page --

    fn wallet_page(&self, page: &mut Page) {
        if !self.known {
            // A look that has not ended says nothing about what is there.
            page.heading("total.value", 1, NOTHING_YET);
            let words = if self.trouble.is_empty() {
                "Loading your addresses."
            } else {
                NOT_LOST
            };
            page.words("total.unread", words);
            return;
        }
        let empty = self.all.is_empty();
        page.named_group("total", "Total balance", Arrangement::Section, |page| {
            page.heading("total.value", 1, self.total());
            if let Some(change) = self.change() {
                let sign = if change >= 0.0 { "+" } else { "" };
                let tone = if change < 0.0 { Tone::Bad } else { Tone::Good };
                let label = format!("{sign}{change:.2}% · 24h");
                page.put(
                    "total.change",
                    elastos_frame_rules::v3::Body::Badge(badge(label, tone)),
                );
            }
            let note = self.balance_note();
            if !note.is_empty() {
                page.status("total.note", note, Tone::Neutral);
            }
            if let (false, Some(address)) = (empty, self.shown()) {
                self.card(page, address);
            }
            page.group("actions", Arrangement::Row, |page| {
                if empty && self.unread {
                    // Nothing is missing, so nothing is made anew.
                } else if empty {
                    page.button("create", "Create address", PRIMARY.icon("plus"));
                    page.button("connect", "Connect a wallet", PLAIN.icon("link"));
                } else {
                    page.button("send", "Send", PRIMARY.icon("send").when(!self.unread));
                    page.button("receive", "Receive", PLAIN.icon("receive"));
                }
                let (label, icon) = if self.hidden {
                    ("Show balances", "eye")
                } else {
                    ("Hide balances", "eye-off")
                };
                page.button("hide", label, QUIET.icon(icon));
                page.button("refresh.here", "Refresh", QUIET.icon("refresh"));
            });
        });
        if let Some(access) = self.access() {
            page.named_group("access", "Permission", Arrangement::Card, |page| {
                page.words("access.text", access.text);
                if access.can_allow {
                    page.button("allow", "Allow", PRIMARY.when(!self.home_asks()));
                }
            });
        }
        if !self.waiting.is_empty() {
            page.heading("waiting.title", 2, "Waiting for you");
            let label = "Requests that wait for you";
            self.list(page, List::Waiting, label, "Nothing waits for you.");
        }
        page.heading("addresses.title", 2, "Addresses");
        if !empty {
            let count = self.all.len();
            let many = if count == 1 { "" } else { "es" };
            page.note("addresses.count", format!("{count} address{many}"));
        }
        if !self.unread {
            page.group("addresses.actions", Arrangement::Row, |page| {
                if !empty {
                    page.button("create", "Create", PLAIN.icon("plus"));
                }
                let import = QUIET.icon("key").when(!self.home_asks());
                page.button("import", "Import a recovery key", import);
            });
        }
        let none = if self.unread {
            NOT_LOST
        } else {
            "Create an address, or connect MetaMask or UniSat under Wallets."
        };
        self.list(page, List::Addresses, "Addresses", none);
        if !empty {
            page.menu(
                "address.menu",
                "Address actions",
                &[
                    ("show", "Show on the card", "card", false),
                    ("rename", "Rename", "edit", false),
                    ("receive-here", "Receive", "receive", false),
                    ("copy", "Copy address", "copy", false),
                    ("default", "Use by default", "star", false),
                    ("key", "Show recovery key", "key", false),
                    ("delete", "Delete address", "trash", true),
                ],
            );
        }
    }

    fn card(&self, page: &mut Page, address: &Address) {
        let which = if self.selected == address.key {
            "Selected"
        } else {
            "Default"
        };
        page.named_group(
            "card",
            &format!("{which} address"),
            Arrangement::Card,
            |page| {
                page.text(
                    "card.name",
                    TextRole::Heading(2),
                    vec![quiet(format!("{which} · ")), plain(address.name.as_str())],
                );
                let place = match address.method {
                    Method::BuiltIn => "Built-in",
                    Method::Other => "Wallet",
                    method => method.label(),
                };
                // All of it stands there: a short one can look like another.
                let line = vec![
                    exact(address.address()),
                    quiet(format!(" · {place} · {}", address.chains)),
                ];
                page.text("card.address", TextRole::Paragraph, line);
                page.group("card.actions", Arrangement::Row, |page| {
                    let copy = PLAIN.icon("copy").copies(address.address());
                    page.button("copied", "Copy address", copy);
                    if self.selected == address.key {
                        page.button("default-card", "Show the default address", QUIET);
                    }
                });
            },
        );
    }

    // -- wallets and settings --

    fn signers_page(&self, page: &mut Page) {
        page.heading("signers.title", 1, "Wallets & signers");
        page.words(
            "signers.about",
            "Which wallets sign you in is managed in System, under Accounts.",
        );
        page.button("accounts", "Open System", QUIET.icon("open"));
        if !self.known || (self.unread && self.lines.is_empty()) {
            let words = if self.trouble.is_empty() {
                "Loading."
            } else {
                NOT_LOST
            };
            page.words("signers.unread", words);
            return;
        }
        crate::browser::draw(page, self.browser, self.phone && self.connector.is_none());
        if !self.book.sign_in_ready {
            page.status(
                "signers.note",
                "Home could not read which wallets sign you in.",
                Tone::Warning,
            );
        }
        if self.connector.is_some() {
            page.button("all-wallets", "Show all wallets", QUIET);
        }
        for method in Method::ALL {
            if self.connector.is_some_and(|chosen| chosen != method) {
                continue;
            }
            let count = count_addresses(self.lines.iter().filter(|line| line.method == method));
            let connected = match method {
                Method::MetaMask => self.book.connections.metamask,
                Method::UniSat => self.book.connections.unisat,
                Method::WalletConnect => self.book.connections.walletconnect,
                Method::BuiltIn => true,
                Method::Other => false,
            };
            if count == 0 && !connected {
                if self.connector == Some(method) {
                    page.heading("unavailable", 2, method.label());
                    page.words("unavailable.note", "This wallet is unavailable.");
                }
                continue;
            }
            let id = method.key();
            page.heading(format!("part.{id}"), 2, method.label());
            let hint = match (method, count) {
                (Method::BuiltIn, 0) => "Addresses of this Home that your passkey protects.".into(),
                (Method::BuiltIn, _) => {
                    format!("Passkey ({count}) · Send, and sites in Browser, need one of these.")
                }
                (Method::MetaMask, 0) => "MetaMask or another wallet in this browser".into(),
                (Method::UniSat, 0) => "Connect with UniSat".into(),
                (Method::WalletConnect, 0) => "Connect with your wallet".into(),
                (Method::WalletConnect, _) if !connected => {
                    format!("{count} connected. A new connection is not possible now.")
                }
                (_, 1) => "1 address".into(),
                _ => format!("{count} addresses"),
            };
            page.note(format!("part.{id}.hint"), hint);
            if method.connects() && connected {
                let label = if count == 0 {
                    "Connect"
                } else {
                    "Add an address"
                };
                // The wallet of the browser answers in Home's own question.
                let free = method == Method::WalletConnect || !self.home_asks();
                page.button(
                    &format!("connect.{id}"),
                    label,
                    PLAIN.icon("link").when(free),
                );
            }
            if count > 0 {
                self.list(page, List::Signers(method), method.label(), "No address.");
            }
        }
    }

    fn settings_page(&self, page: &mut Page) {
        page.heading("settings.title", 1, "Settings");
        if !self.known {
            page.words("settings.unread", "Loading.");
            return;
        }
        page.segments(
            "currency",
            "Show money in",
            &Currency::ALL.map(|it| match it {
                Currency::Usd => ("usd", "USD"),
                Currency::Btc => ("btc", "BTC"),
                Currency::Ela => ("ela", "ELA"),
            }),
            self.currency.key(),
        );
        page.toggle("hidden", "Hide balances", self.hidden);
        let phones = self.all.iter();
        let phones: Vec<&Address> = phones
            .filter(|it| it.method == Method::WalletConnect)
            .take(20)
            .collect();
        if !phones.is_empty() {
            page.named_group(
                "settings.phones",
                "Connected wallets",
                Arrangement::Section,
                |page| {
                    for (at, address) in phones.iter().enumerate() {
                        let name = address.reported().unwrap_or(address.name.clone());
                        let place = if self.hidden {
                            HIDDEN.into()
                        } else {
                            short(address.address())
                        };
                        let line = vec![strong(name), quiet(format!(" · {place}"))];
                        page.text(format!("settings.phone.{at}"), TextRole::Paragraph, line);
                    }
                },
            );
        }
        page.named_group(
            "settings.addresses",
            "Manage addresses",
            Arrangement::Section,
            |page| {
                page.group("settings.actions", Arrangement::Row, |page| {
                    let create = PLAIN.icon("plus").when(!self.unread);
                    page.button("create.here", "Create address", create);
                    let import = PLAIN.icon("key").when(!self.home_asks() && !self.unread);
                    page.button("import.here", "Import a recovery key", import);
                });
                page.note(
                    "settings.kit",
                    "To restore from a Recovery Kit, open This Home and choose Import Recovery Kit.",
                );
            },
        );
    }

    // -- one thing to say yes or no to --

    fn asked(&self, page: &mut Page, request: &Request) {
        page.group("asked.top", Arrangement::Row, |page| {
            page.button("back", "Back", QUIET.icon("back"));
            let count = self.waiting.len();
            if count > 1 && !self.home_asks() {
                page.button("next", format!("Next of {count}"), QUIET.icon("next"));
            }
        });
        page.heading("asked.title", 1, request.title());
        let way = request.way();
        let free = !self.home_asks();
        // Everything else in Wallet is quiet, so this can be loud: the danger is
        // the headline, and the no stands before the text.
        let danger = request.danger && way == Way::Approve;
        if danger {
            page.named_group(
                "danger",
                "This could take your money",
                Arrangement::Card,
                |page| {
                    let who = if request.site().is_some() {
                        "A website"
                    } else {
                        "An app"
                    };
                    let text = format!(
                        "This could take your money. {who} wants you to sign something Wallet \
cannot explain. If you did not expect this, say no."
                    );
                    page.status("danger.text", text, Tone::Bad);
                    page.button("reject.here", "Don’t sign", PRIMARY.when(free));
                    page.note("danger.read", "Read all of it below before you say yes.");
                },
            );
        }
        let who = match request.site() {
            Some(site) => vec![strong(site), plain(" in Browser")],
            None => vec![strong(request.app())],
        };
        page.text("asked.who", TextRole::Paragraph, who);
        if !request.address.is_empty() {
            let chain = chain_name(&request.chain_namespace);
            page.words(
                "asked.with",
                format!("With {} on {chain}", short(&request.address)),
            );
        }
        let reason = request.reason.trim();
        if !request.is_access() && !reason.is_empty() && reason != request.title() {
            page.words("asked.reason", text::cut(reason, 2_000));
        }
        let mut times = vec![time("Asked ", request.created_at, MomentLook::Ago)];
        let end = request.expires_at;
        times.extend(when(" · Answer before ", end, " · ends ", self.now));
        page.text("asked.time", TextRole::Caption, times);
        if let (Way::Approve | Way::HandOver, Some(whole)) = (way, &request.review) {
            review(page, whole);
        }
        match way {
            Way::PutAway => page.status(
                "asked.sent",
                "This transaction may already have been sent. Check your wallet before you send \
again. Dismiss closes this request but does not cancel the transaction in your wallet.",
                Tone::Warning,
            ),
            Way::Elsewhere(method) => page.words(
                "asked.elsewhere",
                format!(
                    "{} shows what you sign. Read it there before you say yes.",
                    method.label()
                ),
            ),
            Way::Later => page.status(
                "asked.later",
                "Home could not check this payment just now. Try again, or reject it.",
                Tone::Warning,
            ),
            Way::Unreadable => page.status(
                "asked.unreadable",
                "Wallet cannot show what this would sign. So you can only reject it.",
                Tone::Warning,
            ),
            _ => {}
        }
        if self.sheet == Sheet::None {
            self.what_became(page, request);
        }
        // The buttons stand below the end of everything that is signed.
        page.group("asked.actions", Arrangement::Row, |page| {
            match way {
                Way::Approve => {
                    let label = if request.is_access() {
                        "Allow"
                    } else {
                        "Approve"
                    };
                    let look = if danger { PLAIN } else { PRIMARY };
                    page.button("approve", label, look.when(free));
                }
                Way::HandOver | Way::Elsewhere(_) => {
                    page.button("approve", "Continue", PRIMARY.when(free));
                }
                Way::Open(app) => {
                    let name = Method::of_connector(app).label();
                    page.button("open-wallet", format!("Open {name}"), PRIMARY);
                }
                Way::Later => page.button("refresh", "Try again", PRIMARY.when(free)),
                Way::PutAway | Way::Unreadable => {}
            }
            let label = match way {
                Way::PutAway => "Dismiss",
                _ if danger => "Don’t sign",
                _ => "Reject",
            };
            page.button("reject", label, DANGER.when(free));
        });
    }

    /// The two ways out of a payment that nobody knows the end of: look at its
    /// chain, or say so. The warning stays after the person said so.
    fn what_became(&self, page: &mut Page, request: &Request) {
        if !request.unanswered && !request.given_up() {
            return;
        }
        page.words(
            "unanswered.text",
            "Your wallet got a request from Home, and nobody knows how it ended. If it was a payment and you \
pay again before you know, you could pay twice.",
        );
        if !request.unanswered {
            return;
        }
        let seen = self.seen_on_chain.get(&request.request_id).copied();
        let (words, tone) = match seen {
            None => ("", Tone::Neutral),
            Some(Seen::Asking) => ("Home looks at the chain.", Tone::Neutral),
            Some(Seen::Nothing) => (
                "The chain does not have this request yet. If your wallet still asks you about it, say no \
there first.",
                Tone::Neutral,
            ),
            Some(Seen::Something) => (
                "This address has sent something since then. It may be this request. Look for it in your \
wallet.",
                Tone::Warning,
            ),
            Some(Seen::Failed) => (
                "Home could not look at the chain. Nothing changed. Try again.",
                Tone::Bad,
            ),
        };
        if !words.is_empty() {
            page.status("unanswered.seen", words, tone);
        }
        page.group("unanswered.actions", Arrangement::Row, |page| {
            let free = seen != Some(Seen::Asking);
            page.button("look", "Look at the chain", PLAIN.when(free));
            page.button("not-sent", "It was not sent", PLAIN.when(free));
        });
    }

    fn paying(&self, page: &mut Page, payment: &Payment, state: &Prepared) {
        let sending = self.sending().is_some();
        page.button("back", "Back", QUIET.icon("back").when(!self.home_asks()));
        page.heading("pay.title", 1, "Review the payment");
        if let Some(address) = self.address(&payment.key) {
            page.text("pay.from", TextRole::Paragraph, payer(address, ""));
            if let Some(why) = self.not_this_one(Some(address)) {
                page.words("pay.other", why);
            }
        }
        if sending {
            page.status(
                "pay.sending",
                "Home asks you to confirm. After your yes this payment is on its way: do not send it \
again. Wallet says here what became of it.",
                Tone::Accent,
            );
        }
        match state {
            Prepared::Waits => page.status("pay.waits", "Preparing the payment.", Tone::Neutral),
            Prepared::Failed(why) => page.status("pay.failed", why.as_str(), Tone::Bad),
            Prepared::Shown {
                review: whole,
                units,
                fee,
                ..
            } => {
                review(page, whole);
                let worth = |units| self.worth(&payment.chain, units);
                let mut about = Vec::new();
                if let Some(worth) = worth(*units) {
                    about.push(plain(format!("The amount is worth {worth}. ")));
                }
                if let Some(worth) = worth(*fee) {
                    about.push(plain(format!("The highest fee is worth {worth}.")));
                }
                if !about.is_empty() {
                    page.text("pay.worth", TextRole::Paragraph, about);
                }
                page.words("pay.last", "Money you send cannot be called back.");
                page.note(
                    "pay.signer",
                    "Home shows this once more, and your passkey signs exactly this.",
                );
                page.group("pay.actions", Arrangement::Row, |page| {
                    let label = format!("Send {} {}", payment.amount, coin_on(&payment.chain));
                    page.button("pay", label, PRIMARY.when(!self.home_asks()));
                });
            }
        }
    }

    /// What this address has of a coin, to the last digit.
    fn has(&self, asset: &Asset) -> String {
        if self.hidden {
            return format!("{HIDDEN} {}", asset.coin);
        }
        asset.exact()
    }

    // -- in front of the window --

    fn sheet(&self, page: &mut Page) {
        let free = !self.working();
        match &self.sheet {
            Sheet::None => {}
            Sheet::Create { kind: None, .. } => {
                page.dialog(
                    "sheet",
                    "Create address",
                    ("", true),
                    "Cancel",
                    false,
                    |page| {
                        self.said_here(page);
                        page.button("create.evm", "EVM", PRIMARY);
                        page.note(
                            "create.evm.about",
                            format!("One address for EVM chains. {EVM_COINS}"),
                        );
                        page.button("create.bitcoin", "Bitcoin", PLAIN);
                        let about = format!("A Bitcoin address of its own. {BITCOIN_STAYS}");
                        page.note("create.bitcoin.about", about);
                        page.words("create.about", "Your passkey protects both.");
                    },
                );
            }
            Sheet::Create {
                kind: Some(kind),
                name,
            } => {
                let (title, hint, about) = match kind {
                    Kind::Evm => ("Create an EVM address", "EVM address", EVM_COINS),
                    Kind::Bitcoin => ("Create a Bitcoin address", "Savings", BITCOIN_STAYS),
                };
                page.dialog("sheet", title, ("", true), "Back", false, |page| {
                    self.said_here(page);
                    if !free {
                        page.status("create.waits", "Home makes the address.", Tone::Neutral);
                    }
                    page.form("sheet.form", title, ("Create", free), |page| {
                        page.field(
                            "name",
                            Field {
                                label: "Name",
                                value: name,
                                hint: &format!("Without a name: {hint}"),
                                most: MOST_NAME,
                                enabled: free,
                                ..LINE
                            },
                        );
                    });
                    page.note("create.about", about);
                });
            }
            Sheet::Rename { key, name } => {
                page.dialog(
                    "sheet",
                    "Rename address",
                    ("", true),
                    "Cancel",
                    false,
                    |page| {
                        self.said_here(page);
                        page.form("sheet.form", "Rename address", ("Save", true), |page| {
                            page.field(
                                "name",
                                Field {
                                    label: "Name",
                                    value: name,
                                    most: MOST_NAME,
                                    ..LINE
                                },
                            );
                        });
                        let count = self.address(key).map_or(1, |it| it.records.len());
                        if count > 1 {
                            page.note(
                                "rename.about",
                                format!("This names the address on its {count} chains."),
                            );
                        }
                    },
                );
            }
            Sheet::Delete { key } => {
                let Some(address) = self.address(key) else {
                    return;
                };
                page.dialog("sheet", "Delete address", ("Delete", true), "Cancel", true, |page| {
                    self.said_here(page);
                    let about = vec![
                        plain("Delete "),
                        strong(address.name.as_str()),
                        plain(format!(" ({}) from Wallet?", short(address.address()))),
                    ];
                    page.text("delete.about", TextRole::Paragraph, about);
                    if address.built_in() {
                        page.status(
                            "delete.warning",
                            "Without its recovery key nobody can use this address or its money again. \
Show and keep the recovery key first.",
                            Tone::Warning,
                        );
                    } else {
                        page.words("delete.other", "Your funds stay unchanged in the wallet that holds them.");
                    }
                    let count = address.records.len();
                    page.note(
                        "delete.passkey",
                        if count > 1 {
                            format!("It stands on {count} chains. Home asks for your passkey for each.")
                        } else {
                            "Home asks for your passkey.".to_string()
                        },
                    );
                });
            }
            Sheet::Remove {
                name,
                about,
                built_in,
                ..
            } => {
                page.dialog("sheet", "Remove address", ("Remove", true), "Cancel", true, |page| {
                    self.said_here(page);
                    let what = vec![plain("Remove "), strong(name.as_str()), plain(" from Wallet?")];
                    page.text("remove.what", TextRole::Paragraph, what);
                    page.note("remove.about", about.as_str());
                    page.words(
                        "remove.after",
                        if *built_in {
                            "You need its recovery key to get this built-in address back. Home asks for your passkey."
                        } else {
                            "Your funds stay unchanged. This does not cancel a transaction in your wallet. \
Removing the last address connected through your wallet also clears Home's saved connection. Your wallet can \
still list this Home until you remove it there. Home asks for your passkey."
                        },
                    );
                });
            }
            Sheet::Records { key, why } => {
                let Some(address) = self.address(key) else {
                    return;
                };
                let title = match why {
                    Choice::Default => "Use by default",
                    Choice::Key => "Recovery key",
                };
                page.dialog("sheet", title, ("", true), "Cancel", false, |page| {
                    self.said_here(page);
                    page.words("records.about", "Choose the chain.");
                    for (at, record) in address.records.iter().enumerate() {
                        let chain = chain_name(&record.chain_namespace);
                        let label = match why {
                            Choice::Default => format!("{chain} · {}", purpose(record)),
                            Choice::Key => chain,
                        };
                        let label = format!("{label} · {}", short(&record.address));
                        page.button(&format!("record.{at}"), label, PLAIN);
                    }
                });
            }
            Sheet::Receive {
                key,
                picture,
                problem,
            } => {
                let Some(address) = self.address(key) else {
                    return;
                };
                page.dialog("sheet", "Receive", ("", true), "Done", false, |page| {
                    self.said_here(page);
                    page.heading("receive.name", 2, address.name.as_str());
                    match (picture, problem.is_empty()) {
                        (Some(picture), _) => {
                            let alt = format!("The code to scan for {}", address.address());
                            page.image("receive.code", picture, &alt, Size::Large);
                        }
                        (None, true) => {
                            page.status("receive.waits", "Preparing the code.", Tone::Neutral)
                        }
                        (None, false) => {
                            page.status("receive.problem", problem.as_str(), Tone::Bad)
                        }
                    }
                    page.text(
                        "receive.address",
                        TextRole::Paragraph,
                        vec![exact(address.address())],
                    );
                    let copy = PRIMARY.icon("copy").copies(address.address());
                    page.button("copied.here", "Copy address", copy);
                    page.status("receive.warning", receive_warning(address), Tone::Warning);
                    if address.record().chain_namespace == text::BITCOIN {
                        page.words("receive.stays", BITCOIN_STAYS);
                    }
                });
            }
            Sheet::SendFrom => {
                page.dialog("sheet", "Send", ("", true), "Cancel", false, |page| {
                    self.said_here(page);
                    if self.sendable().next().is_none() {
                        page.words("send.none", "None of your addresses can send from Home.");
                        let label = "Why each address cannot send";
                        self.list(page, List::CannotSend, label, "You have no address yet.");
                        return;
                    }
                    if let Some(why) = self.not_this_one(None) {
                        page.words("send.shown", why);
                    }
                    page.words("send.about", "Choose the address that pays.");
                    self.list(
                        page,
                        List::SendFrom,
                        "Addresses that can send",
                        "No address can send.",
                    );
                });
            }
            Sheet::SendAsset { key } => {
                let Some(address) = self.address(key) else {
                    return;
                };
                page.dialog("sheet", "Send", ("", true), "Cancel", false, |page| {
                    self.said_here(page);
                    page.text("send.with", TextRole::Paragraph, payer(address, ""));
                    if let Some(why) = self.not_this_one(Some(address)) {
                        page.words("send.other", why);
                    }
                    if address.holds_coins() {
                        page.words("send.which", "Choose what you send.");
                    }
                    for (at, asset) in address.funded().enumerate() {
                        let label = format!("{} on {}", self.has(asset), chain_name(&asset.chain));
                        page.button(&format!("asset.{at}"), label, PLAIN);
                    }
                    if address.incomplete() {
                        page.words(
                            "send.unknown",
                            "Home could not check what this address holds. Try again later.",
                        );
                    } else if !address.holds_coins() {
                        page.words(
                            "send.empty",
                            "Wallet sees no ELA or ETH at this address. If you sent another coin here, it is \
still at this address, but Wallet cannot show or send it.",
                        );
                    }
                    if self.sendable().nth(1).is_some() {
                        page.button("payers", "Choose another address", QUIET.icon("back"));
                    }
                });
            }
            Sheet::SendForm {
                key,
                chain,
                to,
                amount,
                problem,
            } => {
                let Some(address) = self.address(key) else {
                    return;
                };
                let coin = coin_on(chain);
                let title = format!("Send {coin}");
                page.dialog(
                    "sheet",
                    title.as_str(),
                    ("", true),
                    "Cancel",
                    false,
                    |page| {
                        self.said_here(page);
                        if let Problem::Payment(why) = problem {
                            page.status("send.problem", why.as_str(), Tone::Bad);
                        }
                        let on = format!(" on {}", chain_name(chain));
                        page.text("send.from.line", TextRole::Paragraph, payer(address, &on));
                        if let Some(why) = self.not_this_one(Some(address)) {
                            page.words("send.other", why);
                        }
                        let asset = address.assets.iter().find(|asset| asset.chain == *chain);
                        if let Some(asset) = asset.filter(|asset| asset.units.is_some()) {
                            page.words(
                                "send.has",
                                format!("This address has {}.", self.has(asset)),
                            );
                        }
                        let hint = if is_evm(chain) {
                            "An address that starts with 0x"
                        } else {
                            "An address that starts with bc1, 1 or 3"
                        };
                        let (wrong_amount, wrong_to) = match problem {
                            Problem::Amount(why) => (why.as_str(), ""),
                            Problem::To(why) => ("", why.as_str()),
                            _ => ("", ""),
                        };
                        page.form("sheet.form", &title, ("Review", true), |page| {
                            page.field(
                                "send.amount",
                                Field {
                                    label: &format!("Amount in {coin}"),
                                    value: amount,
                                    hint: "For example 0.5",
                                    problem: wrong_amount,
                                    kind: FieldKind::Number,
                                    ..LINE
                                },
                            );
                            page.field(
                                "send.to",
                                Field {
                                    label: "To address",
                                    value: to,
                                    hint,
                                    problem: wrong_to,
                                    ..LINE
                                },
                            );
                        });
                        if self.sendable().nth(1).is_some() {
                            page.button("payers", "Choose another address", QUIET.icon("back"));
                        }
                    },
                );
            }
            Sheet::Past(request) => {
                page.dialog(
                    "sheet",
                    request.story(),
                    ("", true),
                    "Done",
                    false,
                    |page| {
                        self.said_here(page);
                        self.past(page, request);
                        self.what_became(page, request);
                    },
                );
            }
            Sheet::NotSent(request) => {
                let title = "Was this request not sent?";
                page.dialog("sheet", title, ("", true), "Go back", false, |page| {
                    self.said_here(page);
                    if let Some(paid) = &request.paid {
                        page.words("past.paid", paid.as_str());
                    }
                    let seen = self.seen_on_chain.get(&request.request_id);
                    if seen == Some(&Seen::Something) {
                        page.status(
                            "not-sent.since",
                            "This address has sent something since then. Be sure that it was something else.",
                            Tone::Warning,
                        );
                    }
                    page.words(
                        "not-sent.text",
                        "Look in your wallet first. If the request is there, sent or still waiting, go back: if it \
was a payment, you could pay twice. If your wallet still asks you about it, say no there.",
                    );
                    page.button("not-sent", "It was not sent", DANGER.when(free));
                });
            }
            Sheet::Info { title, text } => {
                page.dialog("sheet", title.as_str(), ("", true), "Done", false, |page| {
                    self.said_here(page);
                    page.words("info.text", text.as_str());
                });
            }
        }
    }

    /// Everything that Home knows of a request that is over.
    fn past(&self, page: &mut Page, request: &Request) {
        page.text(
            "past.who",
            TextRole::Paragraph,
            vec![strong(who_asks(request))],
        );
        if let Some(paid) = &request.paid {
            page.words("past.paid", paid.as_str());
        }
        if !request.address.is_empty() {
            let line = vec![plain("With "), exact(request.address.as_str())];
            page.text("past.with", TextRole::Paragraph, line);
        }
        let reason = request.reason.trim();
        if !reason.is_empty() && !request.is_access() {
            page.words("past.reason", text::cut(reason, 2_000));
        }
        page.text(
            "past.when",
            TextRole::Caption,
            when("", request.at(), " · ", self.now),
        );
        if let Some(it) = request.activity_hash() {
            hash(page, "past.hash", it);
        }
    }

    // -- rows --

    pub fn rows(&self, list: List, places: &[u32]) -> Vec<Option<Row>> {
        let at = |place: &u32| *place as usize;
        match list {
            List::Addresses => places
                .iter()
                .map(|place| self.all.get(at(place)).map(|it| self.address_row(it)))
                .collect(),
            List::SendFrom => {
                let all: Vec<&Address> = self.sendable().collect();
                places
                    .iter()
                    .map(|place| all.get(at(place)).map(|it| self.pays_row(it)))
                    .collect()
            }
            List::CannotSend => {
                let cannot = self.all.iter().filter(|it| it.cannot_send().is_some());
                let all: Vec<&Address> = cannot.collect();
                places
                    .iter()
                    .map(|place| all.get(at(place)).map(|it| cannot_row(it)))
                    .collect()
            }
            List::Waiting => places
                .iter()
                .map(|place| self.waiting.get(at(place)).map(waiting_row))
                .collect(),
            List::Activity => places
                .iter()
                .map(|place| {
                    let request = self.page_of_requests(*place);
                    request.map(|it| activity_row(it, self.now))
                })
                .collect(),
            List::Signers(method) => {
                let all: Vec<&Line> = self
                    .lines
                    .iter()
                    .filter(|line| line.method == method)
                    .collect();
                places
                    .iter()
                    .map(|place| all.get(at(place)).map(|it| signer_row(it)))
                    .collect()
            }
        }
    }

    fn balance(&self, address: &Address) -> String {
        if self.hidden {
            HIDDEN.into()
        } else {
            address.balance_text(self.currency, &self.prices)
        }
    }

    fn address_row(&self, address: &Address) -> Row {
        let mut about = vec![plain(format!(
            "{} ({})",
            short(address.address()),
            address.chains
        ))];
        let brand = address.method.label();
        if !address.built_in() && address.method.connects() && address.name != brand {
            about.push(quiet(format!(" · {brand}")));
        }
        if let Some(name) = address.reported().filter(|name| name != brand) {
            about.push(quiet(" · "));
            about.push(quiet(name));
            if address.method == Method::WalletConnect {
                about.push(quiet(" (name reported by the wallet)"));
            }
        }
        // Hidden are the amounts. Which coins there are stays.
        let coin = |asset: &Asset| {
            if self.hidden {
                return badge(asset.coin, Tone::Neutral);
            }
            let amount = text::number(asset.amount, 6);
            badge(format!("{amount} {}", asset.coin), Tone::Neutral)
        };
        let badges = address.funded().take(3).map(coin).collect();
        Row {
            key: address.key.clone(),
            cells: vec![
                vec![plain(address.name.as_str())],
                about,
                vec![plain(self.balance(address))],
            ],
            icon: Some(if address.built_in() { "key" } else { "wallet" }.into()),
            badges,
            enabled: true,
            ..Row::default()
        }
    }

    fn pays_row(&self, address: &Address) -> Row {
        let worth = if address.holds_coins() {
            self.balance(address)
        } else if address.incomplete() {
            "Balance unknown".into()
        } else {
            "No ELA or ETH".into()
        };
        Row {
            key: address.key.clone(),
            cells: vec![
                vec![plain(address.name.as_str())],
                vec![plain(short(address.address()))],
                vec![plain(worth)],
            ],
            icon: Some("key".into()),
            enabled: true,
            ..Row::default()
        }
    }
}

fn cannot_row(address: &Address) -> Row {
    let why = address.cannot_send().unwrap_or_default();
    Row {
        key: address.key.clone(),
        cells: vec![
            vec![plain(address.name.as_str())],
            vec![plain(format!("{} · {why}", short(address.address())))],
            Vec::new(),
        ],
        icon: Some(if address.built_in() { "key" } else { "wallet" }.into()),
        enabled: true,
        ..Row::default()
    }
}

/// Which address pays. It stands on every page of Send.
fn payer(address: &Address, on: &str) -> Vec<Span> {
    vec![
        plain("From "),
        strong(address.name.as_str()),
        plain(format!(" · {}{on}", short(address.address()))),
    ]
}

/// The day, the time, and how far that is from now. Of what is a month away
/// Home writes the day in both, so it stands there once.
fn when(before: &str, seconds: u64, between: &str, now_ms: u64) -> Vec<Span> {
    let mut words = vec![time(before, seconds, MomentLook::DayAndClock)];
    if (now_ms / 1_000).abs_diff(seconds) < 30 * 24 * 60 * 60 {
        words.push(time(between, seconds, MomentLook::Ago));
    }
    words
}

/// A transaction hash, whole, with a button that copies it.
fn hash(page: &mut Page, id: &str, hash: &str) {
    page.words(format!("{id}.label"), "Transaction hash");
    page.text(id, TextRole::Paragraph, vec![exact(hash)]);
    let copy = PLAIN.icon("copy").copies(hash);
    page.button(&format!("{id}.copy"), "Copy transaction hash", copy);
}

fn receive_warning(address: &Address) -> String {
    if address.record().serves_all_evm() {
        return format!("{EVM_COINS} Always choose the right chain in the wallet that sends.");
    }
    if address.record().proof_type == "siwe_erc1271" {
        return format!(
            "This is a contract wallet. It exists only on {}. Coins sent to this address on another \
chain may be lost.",
            address.chains
        );
    }
    format!(
        "Send only {} coins to this address. Others may be lost.",
        address.chains
    )
}

fn who_asks(request: &Request) -> String {
    match request.site() {
        Some(site) => format!("{site} in Browser"),
        None => request.app(),
    }
}

fn waiting_row(request: &Request) -> Row {
    let chain = chain_name(&request.chain_namespace);
    let mut title = vec![plain(request.title())];
    if request.capsule_id == "marketplace"
        && request.is_payment()
        && !request.reason.trim().is_empty()
    {
        title.push(quiet(format!(
            " · {}",
            text::cut(request.reason.trim(), 200)
        )));
    }
    Row {
        key: request.request_id.clone(),
        cells: vec![
            title,
            vec![
                plain(who_asks(request)),
                quiet(format!(" · {} · {chain}", short(&request.address))),
            ],
            vec![time("", request.created_at, MomentLook::Ago)],
        ],
        icon: Some(request.icon().into()),
        enabled: true,
        ..Row::default()
    }
}

fn activity_row(request: &Request, now_ms: u64) -> Row {
    let known = [
        request.site().map(|site| format!("{site} in Browser")),
        request.paid.clone(),
        Some(request.detail()).filter(|detail| !detail.is_empty()),
    ];
    let known: Vec<String> = known.into_iter().flatten().collect();
    Row {
        key: request.request_id.clone(),
        cells: vec![
            vec![
                plain(request.app()),
                plain(format!(" · {}", request.story())),
            ],
            vec![quiet(known.join(" · "))],
            when("", request.at(), " · ", now_ms),
        ],
        icon: Some(request.icon().into()),
        // The line can be longer than the window. Opened, all of it is there.
        enabled: true,
        ..Row::default()
    }
}

fn signer_row(line: &Line) -> Row {
    let mut about = vec![plain(format!(
        "{} · {}",
        chain_name(&line.chain),
        short(&line.address)
    ))];
    if let Some(label) = line.label.as_ref().filter(|label| **label != line.name) {
        about.push(plain(" · "));
        about.push(plain(label.as_str()));
    }
    let used = line.used_for();
    if !used.is_empty() {
        about.push(quiet(format!(" · {used}")));
    }
    let remove = RowButton {
        id: "remove".into(),
        label: "Remove".into(),
        icon: Some("trash".into()),
    };
    Row {
        key: line.key.clone(),
        cells: vec![vec![plain(line.name.as_str())], about, Vec::new()],
        icon: Some(if line.built_in { "key" } else { "wallet" }.into()),
        buttons: line.account_id.iter().map(|_| remove.clone()).collect(),
        enabled: true,
        ..Row::default()
    }
}
