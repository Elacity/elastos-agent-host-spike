//! The numbered copies of the person who asks, for Marketplace: what is theirs,
//! what is lent, what others offer, and one step at a time.
//!
//! The rules are those of `crate::owned_copies`. This file knows the signed-in
//! person and never takes from the page who somebody is: a step is always made
//! in the name of that person. While the switch is off, neither route exists.

use super::*;
use crate::owned_copies::{self as copies, Book, Change, Copy, CopyId, Offer, Refusal};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// One step that a person takes on Marketplace's page.
#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    /// A copy that nobody had yet, at the price the page showed.
    Buy {
        edition: String,
        price: u64,
    },
    Offer {
        copy: CopyId,
        to: Option<String>,
        offer: Offer,
    },
    Withdraw {
        copy: CopyId,
    },
    /// Say yes to what somebody offers, if it is still what the page showed.
    Take {
        copy: CopyId,
        seen: Offer,
    },
    Return {
        copy: CopyId,
    },
}

fn step(home: &FsPath, me: &str, step: Step) -> Result<Book, Refusal> {
    let by = me.to_string();
    let enter = |what| copies::change(home, now_ts(), |_, _| Ok(what));
    match step {
        Step::Buy { edition, price } => copies::buy(home, me, &edition, price),
        Step::Offer { copy, to, offer } => enter(Change::Offered {
            copy,
            by,
            to,
            offer,
        }),
        Step::Withdraw { copy } => enter(Change::Withdrawn { copy, by }),
        Step::Take { copy, seen } => copies::take(home, me, copy, &seen),
        Step::Return { copy } => enter(Change::Returned { copy, by }),
    }
}

/// `GET` and `POST /api/apps/marketplace/copies`. Both answer with everything
/// the page shows, as it is after the step.
pub(super) async fn owned_copies(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let home = home_launch_auth_data_dir(&state.data_dir);
    if !copies::enabled(&home) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let allowed = [MARKETPLACE_CAPSULE_ID];
    let context =
        match require_home_launch_token_for_any_context(&state.data_dir, &headers, &allowed) {
            Ok(context) => context,
            Err(error) => return system_error_response(error),
        };
    let wanted = match body.is_empty() {
        true => None,
        false => match serde_json::from_slice::<Step>(&body) {
            Ok(step) => Some(step),
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let answer = tokio::task::spawn_blocking(move || {
        let person = context.principal_id();
        let Some(me) = copies::profile_of(&home, person) else {
            let why = say!("server.make_your_profile_in_people_first_a_copy");
            return refused("no_profile", why);
        };
        let book = match wanted {
            Some(wanted) => step(&home, &me, wanted),
            None => copies::read(&home),
        };
        match book {
            Ok(book) => {
                let owner = gateway_home_system::require_admin_principal(&home, &context).is_ok();
                let others = contacts(&state, &context);
                let names = Names::of(&home, person, &me, owner, others);
                Json(view(&book, &me, &names, now_ts())).into_response()
            }
            Err(why) => refused(why.code(), &why.to_string()),
        }
    });
    answer
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn refused(code: &str, message: &str) -> Response {
    let body = json!({"code": code, "message": message});
    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// The people whom this person added in People. Without them the rest still works.
fn contacts(state: &GatewayState, context: &HomeLaunchTokenContext) -> Vec<(String, String)> {
    let service = state.collaboration_discovery_service.as_ref();
    let store = service.and_then(|service| {
        gateway_home_system::load_configured_contact_authority_for_context(
            &state.data_dir,
            context,
            Some(service),
        )
        .ok()?
    });
    let known = store.and_then(|authority| authority.store.snapshot().ok());
    known.map_or_else(Vec::new, |known| {
        let known = known.contacts().iter();
        let named =
            known.map(|contact| (contact.remote_profile_did(), contact.remote_display_name()));
        named.map(|(id, name)| (id.into(), name.into())).collect()
    })
}

/// What this Home calls the holders in the register.
struct Names {
    known: BTreeMap<String, String>,
    /// Whom this person can offer a copy to.
    offered: Vec<String>,
}

impl Names {
    /// The people of this Home and the contacts of this person. The owner of the
    /// Home can choose any of them. Everybody else can choose its owners and
    /// their own contacts, and does not learn who else has an account here.
    fn of(
        home: &FsPath,
        person: &str,
        me: &str,
        owner: bool,
        contacts: Vec<(String, String)>,
    ) -> Self {
        let mut names = Self {
            known: BTreeMap::from([(me.to_string(), "you".to_string())]),
            offered: Vec::new(),
        };
        let here = crate::auth::active_passkey_principals(home).unwrap_or_default();
        for other in here.iter().filter(|other| other.principal_id != person) {
            let root =
                crate::auth::principal_stored_localhost_root(Some(home), &other.principal_id);
            let profile = root.ok().and_then(|root| {
                crate::collaboration_profile_authority::load_profile_authority(
                    home,
                    &other.principal_id,
                    &root,
                )
                .ok()?
            });
            let Some(profile) = profile else {
                continue;
            };
            let profile = profile.document();
            if owner || crate::auth::is_admin(other) {
                names.add(profile.profile_did.clone(), profile.display_name.clone());
            }
        }
        for (id, name) in contacts {
            names.add(id, name);
        }
        names
    }

    fn add(&mut self, id: String, name: String) {
        if !self.known.contains_key(&id) {
            self.offered.push(id.clone());
            self.known.insert(id, name);
        }
    }

    /// Somebody whom this Home cannot name is known by the marks of their key.
    fn name(&self, id: &str) -> String {
        self.known.get(id).cloned().unwrap_or_else(|| {
            let key = crate::crypto::decode_did_key(id);
            let marks = key.map(|key| crate::publisher_key::fingerprint(&key));
            format!("somebody with the key {}", marks.unwrap_or_default())
        })
    }
}

fn view(book: &Book, me: &str, names: &Names, now: u64) -> Value {
    let now = book.time(now);
    let mut answer = json!({
        "coins": book.coins(me), "yours": [], "borrowed": [], "offers": [], "editions": [],
        "people": names.offered.iter()
            .map(|id| json!({"id": id, "name": names.known[id]}))
            .collect::<Vec<_>>(),
    });
    let mut put = |list: &str, row: Value| {
        if let Some(rows) = answer[list].as_array_mut() {
            rows.push(row);
        }
    };
    for (edition, issued) in &book.editions {
        let terms = &issued.terms;
        for (number, copy) in &issued.copies {
            let row = |more: Value| {
                let mut row = json!({"copy": {"edition": edition, "number": number},
                    "title": terms.title, "copies": terms.copies});
                if let (Some(row), Value::Object(more)) = (row.as_object_mut(), more) {
                    row.extend(more);
                }
                row
            };
            let loan = copy.loan(now);
            if copy.owner() == me {
                put("yours", row(own(copy, names, terms.may, now)));
            } else if let Some(open) = copy.open() {
                if open.to.as_deref().is_none_or(|to| to == me) {
                    put(
                        "offers",
                        row(
                            json!({"from": names.name(copy.owner()), "offer": open.offer,
                        "for_you": open.to.is_some()}),
                        ),
                    );
                }
            }
            if let Some(loan) = loan.filter(|loan| loan.to == me) {
                put(
                    "borrowed",
                    row(json!({"from": names.name(copy.owner()), "until": loan.until})),
                );
            }
        }
        let left = terms.copies as usize - issued.copies.len();
        if left > 0 {
            put(
                "editions",
                json!({"edition": edition, "title": terms.title, "copies": terms.copies,
                    "left": left, "price": terms.price, "may": terms.may,
                    "maker": names.name(&terms.maker)}),
            );
        }
    }
    answer
}

fn own(copy: &Copy, names: &Names, may: copies::Allowed, now: u64) -> Value {
    let loan = copy.loan(now);
    let owners = copy.owners().iter();
    json!({
        "may": may,
        "lent": loan.map(|loan| json!({"to": names.name(&loan.to), "until": loan.until})),
        "offered": copy.open().map(|open| json!({
            "to": open.to.as_deref().map(|to| names.name(to)), "offer": open.offer})),
        "owners": owners
            .map(|(id, since)| json!({"name": names.name(id), "since": since}))
            .collect::<Vec<_>>(),
    })
}

/// The edition behind an app in Marketplace, for the person who looks at it.
/// `None`: its item is no numbered copy, or the switch is off, and the chain
/// answers as always.
pub(super) struct Sale {
    home: PathBuf,
    person: String,
    policy: elastos_common::AccessPolicy,
}

impl Sale {
    pub(super) fn of(
        state: &GatewayState,
        person: &str,
        policy: Option<&elastos_common::AccessPolicy>,
    ) -> Option<Self> {
        let home = home_launch_auth_data_dir(&state.data_dir);
        let numbered = |it: &&elastos_common::AccessPolicy| {
            it.chain == elastos_common::owned_copy::OWNED_COPIES_CHAIN && copies::enabled(&home)
        };
        let policy = policy.filter(numbered)?.clone();
        let person = person.into();
        Some(Self {
            home,
            person,
            policy,
        })
    }

    /// In the words that Marketplace has for every pass: held, or for sale at a
    /// price, or why not.
    pub(super) async fn look(self) -> Value {
        self.answer(None).await
    }

    /// Buys one copy at the price the person agreed to. Whoever can open one
    /// pays for nothing.
    pub(super) async fn buy(self, price: &str) -> Value {
        let price = price.strip_prefix("0x");
        let price = price.and_then(|price| u64::from_str_radix(price, 16).ok());
        // A price that is no number of coins is not the one of the edition.
        self.answer(Some(price.unwrap_or(u64::MAX))).await
    }

    async fn answer(self, pays: Option<u64>) -> Value {
        let done = tokio::task::spawn_blocking(move || self.answer_now(pays));
        done.await.unwrap_or_else(|_| not_sold("pass_unchecked"))
    }

    fn answer_now(&self, pays: Option<u64>) -> Value {
        let Some(me) = copies::profile_of(&self.home, &self.person) else {
            return told(say!("server.make_your_profile_in_people_first_a_copy"));
        };
        let id = self.policy.canonical_item_id();
        let book = match copies::read(&self.home) {
            Ok(book) => book,
            Err(_) => return not_sold("pass_unchecked"),
        };
        match book.opens(&id, &me, now_ts()) {
            Some(copy) if copy.lent_until.is_none() => return json!({"state": "held"}),
            Some(_) => {
                return told(say!("server.a_copy_of_this_app_is_lent_to_you_under_your"));
            }
            None => {}
        }
        if let Some(price) = pays {
            return match copies::buy(&self.home, &me, &id, price) {
                Ok(_) => json!({"state": "held"}),
                Err(why) => told(&why.to_string()),
            };
        }
        let Some(issued) = book.editions.get(&id) else {
            return told(&Refusal::NoEdition.to_string());
        };
        if issued.free().is_none() {
            return not_sold("pass_not_sold");
        }
        let price = format!("{:#x}", issued.terms.price);
        json!({"state": "offered", "chain": "the test register", "offers": [{
            "seller": self.policy.contract, "price": price, "quantity": "0x1",
            "pay_token": RUNTIME_CUSTODY_NATIVE_PAY_TOKEN,
            "currency": {"symbol": "test coins", "decimals": 0}}]})
    }
}

fn not_sold(code: &str) -> Value {
    json!({"state": "refused", "started": false, "code": code})
}

fn told(why: &str) -> Value {
    json!({"state": "refused", "started": false, "code": "copy_refused", "message": why})
}
