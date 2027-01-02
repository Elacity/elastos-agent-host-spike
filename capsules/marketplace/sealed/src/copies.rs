//! The numbered copies of the person who looks: theirs, lent to them, offered
//! to them, and for sale. Home keeps the register and applies its rules. This
//! file reads what Home answered, says it in words, and names one step at a
//! time. The page is there while the owner of this Home has switched numbered
//! copies on.

use serde_json::{json, Value};

use crate::store::{rows, text};
use crate::words::count;

/// While the page is open, an offer of somebody else appears by itself.
pub const LOOK_AGAIN: u64 = 10_000;
pub const MOST_COINS: u64 = 1_000_000;
const NAME: usize = 200;

/// How long a copy can be lent: minutes, and the words.
pub const LOANS: [(u64, &str); 6] = [
    (2, "2 minutes, to try it"),
    (60, "1 hour"),
    (1_440, "1 day"),
    (10_080, "1 week"),
    (43_200, "30 days"),
    (525_600, "1 year"),
];

pub fn coins(number: u64) -> String {
    count(number, "test coin", "test coins")
}

fn how_long(minutes: u64) -> String {
    let named = LOANS.iter().find(|(value, _)| *value == minutes);
    let named = named.and_then(|(_, words)| words.split(',').next());
    named.map_or_else(|| count(minutes, "minute", "minutes"), str::to_owned)
}

/// What somebody gives for a copy, or lets go of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deal {
    Gift,
    Loan(u64),
    Sale(u64),
}

impl Deal {
    fn read(value: &Value) -> Option<Self> {
        Some(match value["kind"].as_str()? {
            "gift" => Self::Gift,
            "loan" => Self::Loan(value["minutes"].as_u64()?),
            "sale" => Self::Sale(value["price"].as_u64()?),
            _ => return None,
        })
    }

    fn ask(&self) -> Value {
        match self {
            Self::Gift => json!({"kind": "gift"}),
            Self::Loan(minutes) => json!({"kind": "loan", "minutes": minutes}),
            Self::Sale(price) => json!({"kind": "sale", "price": price}),
        }
    }

    /// The button of these very terms. A press on earlier ones does nothing.
    pub fn button(&self) -> String {
        match self {
            Self::Gift => "take-gift".into(),
            Self::Loan(minutes) => format!("take-loan-{minutes}"),
            Self::Sale(price) => format!("take-sale-{price}"),
        }
    }

    pub fn verb(&self) -> String {
        match self {
            Self::Gift => "Take it".into(),
            Self::Loan(_) => "Borrow it".into(),
            Self::Sale(price) => format!("Buy for {}", coins(*price)),
        }
    }
}

/// What the maker lets an owner do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct May {
    pub give: bool,
    pub lend_days: u64,
    pub sell: bool,
    maker_share: u64,
}

impl May {
    pub fn says(&self) -> Vec<String> {
        let mut words =
            vec!["Open it for as long as you own it, also when its maker has stopped.".to_string()];
        if self.give {
            words.push("Give it away.".into());
        }
        if self.lend_days > 0 {
            let days = count(self.lend_days, "day", "days");
            words.push(format!("Lend it for up to {days}."));
        }
        if self.sell {
            words.push(match self.maker_share {
                0 => "Sell it on.".into(),
                share => format!("Sell it on. {share} percent of the price goes to its maker."),
            });
        }
        words
    }
}

/// Where a copy stands for this person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Yours {
        may: May,
        /// To whom, and until when.
        lent: Option<(String, u64)>,
        offered: Option<(Option<String>, Deal)>,
        owners: Vec<(String, u64)>,
    },
    Borrowed {
        from: String,
        until: u64,
    },
    Offered {
        from: String,
        deal: Deal,
        for_you: bool,
    },
    /// Copies that nobody had yet.
    New {
        left: u64,
        price: u64,
        maker: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub title: String,
    edition: String,
    pub number: u64,
    of: u64,
    pub state: State,
}

impl Copy {
    fn read(row: &Value, state: State) -> Option<Self> {
        let title = text(row, "title", NAME);
        let copy = &row["copy"];
        let edition = row["edition"].as_str().or(copy["edition"].as_str())?;
        Some(Self {
            title: if title.is_empty() {
                "App".into()
            } else {
                title
            },
            edition: edition.into(),
            number: copy["number"].as_u64().unwrap_or_default(),
            of: row["copies"].as_u64()?,
            state,
        })
    }

    fn yours(row: &Value) -> Option<Self> {
        let may = &row["may"];
        let (lent, offered) = (&row["lent"], &row["offered"]);
        let owners = row["owners"].as_array().into_iter().flatten();
        let state = State::Yours {
            may: May {
                give: may["give"] == true,
                lend_days: may["lend_days"].as_u64().unwrap_or_default(),
                sell: may["sell"] == true,
                maker_share: may["maker_share"].as_u64().unwrap_or_default(),
            },
            lent: lent["until"]
                .as_u64()
                .map(|until| (text(lent, "to", NAME), until)),
            offered: match offered.is_object() {
                true => {
                    let to = Some(text(offered, "to", NAME)).filter(|to| !to.is_empty());
                    Some((to, Deal::read(&offered["offer"])?))
                }
                false => None,
            },
            owners: owners
                .map(|owner| {
                    let since = owner["since"].as_u64().unwrap_or_default();
                    (text(owner, "name", NAME), since)
                })
                .collect(),
        };
        Self::read(row, state)
    }

    fn borrowed(row: &Value) -> Option<Self> {
        let state = State::Borrowed {
            from: text(row, "from", NAME),
            until: row["until"].as_u64()?,
        };
        Self::read(row, state)
    }

    fn offered(row: &Value) -> Option<Self> {
        let state = State::Offered {
            from: text(row, "from", NAME),
            deal: Deal::read(&row["offer"])?,
            for_you: row["for_you"] == true,
        };
        Self::read(row, state)
    }

    fn new(row: &Value) -> Option<Self> {
        let state = State::New {
            left: row["left"].as_u64()?,
            price: row["price"].as_u64().unwrap_or_default(),
            maker: text(row, "maker", NAME),
        };
        Self::read(row, state)
    }

    pub fn which(&self) -> String {
        format!("Copy {} of {}", self.number, self.of)
    }

    fn name(&self) -> Value {
        json!({"edition": self.edition, "number": self.number})
    }

    /// The list that it stands in.
    pub fn list(&self) -> &'static str {
        match self.state {
            State::Offered { for_you: true, .. } => "for-you",
            State::Yours { .. } => "yours",
            State::Borrowed { .. } => "borrowed",
            _ => "for-sale",
        }
    }

    /// What stands under its title.
    pub fn says(&self) -> String {
        match &self.state {
            State::Yours { lent, offered, .. } => {
                let how = match (lent, offered) {
                    (Some((to, _)), _) => format!("Lent to {to}"),
                    (_, None) => "Yours".into(),
                    (_, Some((to, deal))) => {
                        let to = to.as_ref().map(|to| format!(" to {to}"));
                        let to = to.unwrap_or_default();
                        match deal {
                            Deal::Gift => format!("Offered{to} as a gift"),
                            Deal::Loan(minutes) => {
                                format!("Offered{to} for {}", how_long(*minutes))
                            }
                            Deal::Sale(price) => format!("For sale for {}{to}", coins(*price)),
                        }
                    }
                };
                format!("{} · {how}", self.which())
            }
            State::Borrowed { from, .. } => format!("{} · From {from}", self.which()),
            State::Offered { from, deal, .. } => {
                let how = match deal {
                    Deal::Gift => format!("A gift from {from}"),
                    Deal::Loan(minutes) => {
                        format!("A loan from {from}, for {}", how_long(*minutes))
                    }
                    Deal::Sale(_) => format!("Sold by {from}"),
                };
                format!("{} · {how}", self.which())
            }
            State::New { left, maker, .. } => {
                format!("{left} of {} copies left · Made by {maker}", self.of)
            }
        }
    }

    /// When a loan ends, in seconds of the day.
    pub fn until(&self) -> Option<u64> {
        match &self.state {
            State::Yours { lent, .. } => lent.as_ref().map(|(_, until)| *until),
            State::Borrowed { until, .. } => Some(*until),
            _ => None,
        }
    }

    /// The button of its row: its id names the terms, so that a press on
    /// earlier ones changes nothing.
    pub fn button(&self) -> (String, String) {
        match &self.state {
            State::Yours { .. } => ("view".into(), "View".into()),
            State::Borrowed { .. } => ("return".into(), "Give back".into()),
            State::Offered { deal, .. } => (deal.button(), deal.verb()),
            State::New { price: 0, .. } => ("get-0".into(), "Get a copy".into()),
            State::New { price, .. } => {
                (format!("get-{price}"), format!("Buy for {}", coins(*price)))
            }
        }
    }

    /// The step behind that button, and what to say when it is done.
    pub fn step(&self) -> Option<(Value, &'static str)> {
        Some(match &self.state {
            State::Yours { .. } => return None,
            State::Borrowed { .. } => (
                json!({"step": "return", "copy": self.name()}),
                "You gave the copy back.",
            ),
            State::Offered { deal, .. } => (
                json!({"step": "take", "copy": self.name(), "seen": deal.ask()}),
                match deal {
                    Deal::Loan(_) => "The copy is lent to you.",
                    _ => "The copy is yours.",
                },
            ),
            State::New { price, .. } => (
                json!({"step": "buy", "edition": self.edition, "price": price}),
                "The copy is yours.",
            ),
        })
    }

    pub fn withdraw(&self) -> Value {
        json!({"step": "withdraw", "copy": self.name()})
    }

    /// The step behind the form, or what is missing in it.
    pub fn offer(&self, draft: &Draft) -> Result<Value, &'static str> {
        let deal = match draft.kind.as_str() {
            "gift" => Deal::Gift,
            "loan" => Deal::Loan(draft.minutes),
            _ => {
                let price = draft.price.trim();
                let digits = !price.is_empty() && price.bytes().all(|ch| ch.is_ascii_digit());
                let price = price
                    .parse()
                    .ok()
                    .filter(|price| digits && *price <= MOST_COINS);
                Deal::Sale(price.ok_or("Write a price in whole test coins, up to 1,000,000.")?)
            }
        };
        let to = match draft.to.as_str() {
            ANYBODY if matches!(deal, Deal::Sale(_)) => Value::Null,
            ANYBODY | "" => return Err("Choose who gets it."),
            person => json!(person),
        };
        Ok(json!({"step": "offer", "copy": self.name(), "to": to, "offer": deal.ask()}))
    }

    pub fn is(&self, other: &Self) -> bool {
        self.list() == other.list() && self.edition == other.edition && self.number == other.number
    }
}

/// "Whoever pays first", as a choice beside the names of people.
pub const ANYBODY: &str = "anybody";

/// What a person has chosen and typed in the form of one copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub kind: String,
    pub to: String,
    pub minutes: u64,
    pub price: String,
    pub problem: String,
}

/// Everything that Home said about the copies, at one time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copies {
    pub coins: u64,
    pub all: Vec<Copy>,
    /// Whom this person can offer a copy to: Home's name for them here, and
    /// theirs.
    pub people: Vec<(String, String)>,
}

impl Copies {
    pub fn read(answer: &Value) -> Option<Self> {
        let person = |row: &Value| {
            let id = row["id"].as_str().filter(|id| id.len() <= 64)?;
            Some((id.to_string(), text(row, "name", NAME)))
        };
        let mut all = rows(answer, "offers", Copy::offered).0;
        all.extend(rows(answer, "yours", Copy::yours).0);
        all.extend(rows(answer, "borrowed", Copy::borrowed).0);
        all.extend(rows(answer, "editions", Copy::new).0);
        Some(Self {
            coins: answer["coins"].as_u64()?,
            all,
            people: rows(answer, "people", person).0,
        })
    }

    /// The same copy in the same list, as it is now.
    pub fn now(&self, copy: &Copy) -> Option<&Copy> {
        self.all.iter().find(|now| now.is(copy))
    }

    /// What this person can do with a copy of theirs: the names for the form.
    pub fn kinds(&self, may: &May) -> Vec<(&'static str, &'static str)> {
        let somebody = !self.people.is_empty();
        [
            ("gift", "Give it away", may.give && somebody),
            ("loan", "Lend it", may.lend_days > 0 && somebody),
            ("sale", "Sell it on", may.sell),
        ]
        .into_iter()
        .filter_map(|(kind, words, can)| can.then_some((kind, words)))
        .collect()
    }

    pub fn draft(&self, may: &May) -> Draft {
        let kinds = self.kinds(may);
        Draft {
            kind: kinds.first().map_or("", |(kind, _)| kind).into(),
            to: self
                .people
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| {
                    if may.sell {
                        ANYBODY.into()
                    } else {
                        String::new()
                    }
                }),
            minutes: LOANS[0].0,
            ..Draft::default()
        }
    }

    /// Only a sale can be for anybody. If the chosen person leaves the
    /// list, the owner has to choose again, even after editing the price.
    pub fn fit(&self, draft: &mut Draft) {
        if draft.to == ANYBODY && draft.kind != "sale" {
            draft.to = self
                .people
                .first()
                .map(|(id, _)| id.clone())
                .unwrap_or_default();
        } else if draft.to != ANYBODY && !self.people.iter().any(|(id, _)| *id == draft.to) {
            draft.to.clear();
        }
    }
}

pub fn loans(may: &May) -> impl Iterator<Item = (u64, &'static str)> {
    let most = may.lend_days * 1_440;
    LOANS
        .into_iter()
        .filter(move |(minutes, _)| *minutes <= most)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn answer() -> Value {
        let copy = |number: u32| json!({"edition": "owned-copies-test:k:game", "number": number});
        json!({
            "coins": 100,
            "people": [{"id": "person:1", "name": "Ana"}],
            "yours": [{"copy": copy(1), "title": "Game", "copies": 9, "lent": null, "offered": null,
                "may": {"give": true, "lend_days": 7, "sell": true, "maker_share": 5},
                "owners": [{"name": "Ben", "since": 1_800_000_000u64}, {"name": "you", "since": 1_800_000_100u64}]}],
            "borrowed": [{"copy": copy(2), "title": "Game", "copies": 9, "from": "Ana", "until": 1_800_000_000u64}],
            "offers": [{"copy": copy(3), "title": "Game", "copies": 9, "from": "Ana", "for_you": true,
                "offer": {"kind": "loan", "minutes": 60}},
                {"copy": copy(4), "title": "Game", "copies": 9, "from": "Ben", "for_you": false,
                "offer": {"kind": "sale", "price": 5}}],
            "editions": [{"edition": "owned-copies-test:k:game", "title": "Game", "copies": 9, "left": 5,
                "price": 10, "maker": "Cleo", "may": {}}],
        })
    }

    #[test]
    fn a_step_is_whole_or_says_what_is_missing() {
        let copies = Copies::read(&answer()).unwrap();
        let yours = copies
            .all
            .iter()
            .find(|copy| copy.list() == "yours")
            .unwrap();
        let State::Yours { may, .. } = &yours.state else {
            panic!()
        };
        let mut draft = copies.draft(may);
        assert_eq!(
            (draft.kind.as_str(), draft.to.as_str()),
            ("gift", "person:1")
        );
        assert_eq!(
            yours.offer(&draft).unwrap()["offer"],
            json!({"kind": "gift"})
        );
        draft.kind = "sale".into();
        draft.to = ANYBODY.into();
        for wrong in ["", "-1", "1.5", "+5", "1000001", "x"] {
            draft.price = wrong.into();
            assert!(yours.offer(&draft).is_err(), "{wrong}");
        }
        draft.price = " 12 ".into();
        let step = yours.offer(&draft).unwrap();
        assert_eq!(
            (&step["to"], &step["offer"]["price"]),
            (&Value::Null, &json!(12))
        );
        // Nobody lends a copy to "whoever pays first".
        draft.kind = "loan".into();
        assert!(yours.offer(&draft).is_err());
        copies.fit(&mut draft);
        assert_eq!(yours.offer(&draft).unwrap()["to"], "person:1");
        assert_eq!(loans(may).count(), 4);
    }
}
