//! What the service `catalog` says and does about passes of paid apps, the
//! hosting pool, a payment that was sent again, services for apps, WebSpaces of
//! other people, and numbered copies. As everywhere in `catalog`, the handler of the page answers, and this
//! file only picks what a screen needs.

use super::super::gateway_marketplace::{
    DEFAULT_POOL_CONNECT_OPERATION, DEFAULT_POOL_CONNECT_SCHEMA,
};
use super::*;

const POOL_NOT_CONNECTED: &str = say!("server.the_default_hosting_pool_could_not_be");
const OWNER_CONNECTS: &str = say!("server.only_the_owner_of_this_home_can_connect_a");
const OWNER_REMOVES_SERVICES: &str = say!("server.only_the_owner_of_this_home_can_remove");
const SERVICE_CHANGED: &str = say!("server.this_service_or_the_apps_that_use_it_changed");
const SERVICE_STAYS: &str = say!("server.the_service_was_not_removed_close_it_and_try");
const OWNER_ENDS_STAYS: &str = say!("server.only_the_owner_of_this_home_can_end_the_stay");
const WEBSPACE_STAYS: &str = say!("server.the_webspace_was_not_removed_close_it_and");
const NOT_ASKED: &str = say!("server.home_could_not_ask_about_this_publisher_try");
const COPIES_OFF: &str = say!("server.numbered_copies_are_switched_off_on_this_home");
const COPIES_AWAY: &str = say!("server.home_did_not_answer_your_copies_show_what_is");

/// The terms that the person pressed Buy on, for the pass of one offer.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BuyPass {
    id: String,
    seller: String,
    price: String,
    pay_token: String,
    /// Home said before that this purchase waits: it only goes on.
    #[serde(default)]
    go_on: bool,
}

/// The offers on which people pressed Buy since Home started: whose, which one,
/// and its announcement. A purchase goes on when the publisher takes the offer
/// back or puts a new version in its place, and then only this still says which
/// pass it was about.
static PRESSED_ON: std::sync::Mutex<Vec<(String, Value)>> = std::sync::Mutex::new(Vec::new());
const MOST_PRESSED_ON: usize = 256;

/// What Home says when there is no such offer. `started`: a purchase of its pass
/// is under way all the same.
fn offer_ended(started: bool) -> Value {
    json!({"state": "refused", "code": "terms_changed", "current": null, "started": started})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RemoveService {
    id: String,
    files: bool,
}

/// A service with exactly the apps that a person saw beside it. Another version
/// or another app makes another name, so an old screen removes nothing new.
fn service_id(row: &Value) -> String {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    let what = format!("{} {}", field("service"), field("bundle_cid"));
    format!(
        "service:{}",
        short_hash([&what, &row["used_by"].to_string()])
    )
}

/// A WebSpace of somebody else as a person saw it. A newer one has another name.
fn webspace_id(row: &Value) -> String {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    format!("webspace:{}", short_hash([field("name"), field("sha256")]))
}

/// The WebSpaces of other people that are guests on this Home, for its owner.
pub(super) fn webspaces(market: &Value) -> Vec<Value> {
    let rows = market["webspaces"].as_array().into_iter().flatten();
    let rows = rows.map(|row| {
        let field = |name: &str| row[name].as_str().unwrap_or_default();
        let about = Some(field("about")).filter(|about| !about.trim().is_empty());
        json!({
            "id": webspace_id(row),
            "title": Some(field("title")).filter(|title| !title.is_empty()).unwrap_or(field("name")),
            "version": field("version"),
            "key": field("publisher_key"),
            "about": about.unwrap_or(say!("server.the_publisher_gave_no_description")),
            "state": field("state"),
            "says": row["words"],
        })
    });
    rows.collect()
}

fn users(row: &Value) -> Vec<String> {
    let users = row["used_by"].as_array().into_iter().flatten();
    let users = users.filter_map(|user| user["app_name"].as_str());
    users.map(str::to_owned).collect()
}

/// The services of other publishers on this Home, for who manages them.
pub(super) fn services(market: &Value) -> Vec<Value> {
    let rows = market["services"].as_array().into_iter().flatten();
    let rows = rows.map(|row| {
        let field = |name: &str| row[name].as_str().unwrap_or_default();
        let about = Some(field("about")).filter(|about| !about.trim().is_empty());
        json!({
            "id": service_id(row),
            "word": field("word"),
            "version": field("version"),
            "key": field("publisher_key"),
            "about": about.unwrap_or(say!("server.the_publisher_gave_no_description")),
            "state": field("state"),
            "note": row["note"],
            "update": row["update"],
            "can": row["words"],
            "saved": row["saved_bytes"].as_u64(),
            "used_by": users(row),
        })
    });
    rows.collect()
}

/// A person whom the register of copies names. The app gets a name for them that
/// says nothing elsewhere.
fn person_id(person: &str) -> String {
    format!("person:{}", short_hash(["copies", person]))
}

/// The answer about a pass, or why Home would not take its app. `started`: a
/// purchase of it was under way before this question.
fn about_pass(reply: &Reply, started: bool) -> Value {
    if reply.status == StatusCode::FORBIDDEN {
        let said = owner_only(
            reply,
            say!("server.only_the_owner_of_this_home_can_buy_an_app"),
        );
        return json!({"state": "refused", "code": "not_owner", "started": started, "said": said});
    }
    let body = &reply.body;
    match body["state"].as_str() {
        Some("offered" | "held" | "buying" | "waiting" | "refused") => body.clone(),
        _ if reply.code().is_empty() => json!({"state": "unknown"}),
        _ => json!({"state": "refused", "code": "app_refused",
            "started": body["started"] == true, "said": install_refusal(reply).text}),
    }
}

impl Asker<'_> {
    async fn on_pass(&self, buying: bool, body: &Value) -> Reply {
        let (state, headers) = self.at();
        let uri = match buying {
            true => "/api/apps/marketplace/capsules/buy",
            false => "/api/apps/marketplace/capsules/pass",
        };
        let uri = axum::http::Uri::from_static(uri);
        let body = Bytes::from(body.to_string());
        heard(gateway_marketplace_pass::app_pass(state, headers, uri, body).await).await
    }

    /// This person's press on one offer, in this Home.
    fn press_on(&self, id: &str) -> String {
        let person = self.context.principal_id();
        format!("{:?}", (&self.state.data_dir, person, id))
    }

    fn remember_press(&self, id: &str, announcement: &Value) {
        let press = self.press_on(id);
        let mut all = PRESSED_ON.lock().unwrap();
        all.retain(|old| old.0 != press);
        if all.len() >= MOST_PRESSED_ON {
            all.remove(0);
        }
        all.push((press, announcement.clone()));
    }

    fn pressed_on(&self, id: &str) -> Option<Value> {
        let press = self.press_on(id);
        let all = PRESSED_ON.lock().unwrap();
        let old = all.iter().find(|old| old.0 == press)?;
        Some(old.1.clone())
    }

    /// Whether this person holds the pass of an offered app, buys it, or can buy
    /// it, and at which price. Nothing changes. After the offer has ended it
    /// says how a purchase stands, and no price.
    pub(super) async fn pass(&self, id: &str) -> Result<Value, Refusal> {
        let (notice, ended) = match self.offered(id).await {
            Ok(mut row) => (row["announcement"].take(), false),
            Err(gone) if gone.kind == Why::NotFound => match self.pressed_on(id) {
                Some(notice) => (notice, true),
                None => return Ok(offer_ended(false)),
            },
            Err(away) => return Err(away),
        };
        let reply = self.on_pass(false, &json!({"announcement": notice})).await;
        let told = about_pass(&reply, false);
        Ok(match ended && told["state"] == "offered" {
            true => offer_ended(false),
            false => told,
        })
    }

    /// The offer has ended. A purchase that Home has recorded goes on all the
    /// same, and nothing starts. `started`: there was one before.
    async fn buy_ended(&self, id: &str, agreed: &Value, started: bool) -> Value {
        let Some(notice) = self.pressed_on(id) else {
            return offer_ended(started);
        };
        let ask = json!({"announcement": notice, "agreed": agreed, "go_on": true});
        let reply = self.on_pass(true, &ask).await;
        match reply.code() {
            "publisher_trust_required" => offer_ended(reply.body["started"] == true),
            "purchase_ended" if !started => offer_ended(false),
            _ => about_pass(&reply, started),
        }
    }

    /// Starts the purchase on exactly these terms, or goes on with the one that
    /// Home has recorded. The yes to money is given in Wallet. A new publisher
    /// needs the owner's yes first, as for an installation.
    pub(super) async fn buy_pass(&self, asked: BuyPass) -> Result<Value, Refusal> {
        let agreed =
            json!({"seller": asked.seller, "price": asked.price, "pay_token": asked.pay_token});
        let mut started = asked.go_on;
        for first in [true, false] {
            // The publisher signs the offer again from time to time.
            let row = match self.offered(&asked.id).await {
                Ok(row) => row,
                Err(gone) if gone.kind == Why::NotFound => {
                    return Ok(self.buy_ended(&asked.id, &agreed, started).await)
                }
                Err(away) => return Err(away),
            };
            self.remember_press(&asked.id, &row["announcement"]);
            let did = row["publisher_did"].as_str().unwrap_or_default();
            let decision = gateway_home_publisher_trust::decision(&self.state.data_dir, did);
            let ask = json!({"announcement": row["announcement"], "agreed": agreed, "go_on": asked.go_on});
            let reply = self.on_pass(true, &ask).await;
            if reply.code() != "publisher_trust_required" {
                return Ok(about_pass(&reply, started));
            }
            started = reply.body["started"] == true;
            let approved = match first {
                true => self.publisher_approved(&asked.id, decision).await,
                false => Err(refused(Why::Denied, NOT_APPROVED)),
            };
            match approved {
                Ok(()) => {}
                Err(gone) if gone.kind == Why::NotFound => {
                    return Ok(self.buy_ended(&asked.id, &agreed, started).await)
                }
                Err(_) => break,
            }
        }
        Ok(json!({"state": "refused", "code": "no_publisher", "started": started}))
    }

    /// The hash of a payment that the person sent again in their own wallet with
    /// a higher fee. Home checks it on the chain.
    pub(super) async fn replace_fee(&self, params: Value) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let request = Json(wanted(params)?);
        let reply = protected_content_fee_replacement(state, headers, request).await;
        let reply = heard(reply).await;
        Ok(match reply.body["status"].as_str() {
            Some("verified") if reply.status.is_success() => json!({"done": {}}),
            _ => json!({"refused": {"said": reply.body["message"]}}),
        })
    }

    /// After the owner took an approval back, Home asks as for a new publisher.
    /// The answer comes when they decided.
    pub(super) async fn ask_publisher(&self, id: &str) -> Result<Value, Refusal> {
        let row = self.installation(id).await?;
        let did = row["publisher_did"].as_str().unwrap_or_default();
        let decision = gateway_home_publisher_trust::decision(&self.state.data_dir, did);
        let ask = json!({"publisher_did": did, "app_name": row["name"]});
        let uri = "/api/apps/marketplace/capsules/ask-publisher";
        let reply = self.to_market(uri, &ask).await;
        if reply.status == StatusCode::FORBIDDEN {
            return Err(refused(Why::Denied, owner_only(&reply, OWNER_ASKS)));
        }
        reply.ok(|_| refused(Why::Conflict, NOT_ASKED))?;
        Ok(json!({"approved": decision.approved().await.unwrap_or(false)}))
    }

    pub(super) fn pool_question(&self) -> Result<Question, Refusal> {
        if ensure_admin_context(&self.state.data_dir, self.context).is_err() {
            return Err(refused(Why::Denied, OWNER_CONNECTS));
        }
        let intent = json!({"schema": DEFAULT_POOL_CONNECT_SCHEMA});
        Ok(Question {
            title: say!("server.connect_the_default_hosting_pool").into(),
            says: vec![
                say!("server.it_keeps_the_keys_of_protected_items_items").into(),
                say!("server.you_see_it_in_custody").into(),
            ],
            yes: "Connect".into(),
            danger: false,
            passkey: Some((DEFAULT_POOL_CONNECT_OPERATION, intent)),
        })
    }

    pub(super) async fn connect_pool(&self, proof: Option<&Proof<'_>>) -> Result<Value, Refusal> {
        let proof = proof.ok_or_else(|| refused(Why::Denied, POOL_NOT_CONNECTED))?;
        let request =
            json!({"schema": DEFAULT_POOL_CONNECT_SCHEMA, "step_up_token": proof.step_up_token});
        let (state, headers) = self.at();
        let request = Ok(Json(wanted(request)?));
        let reply = protected_content_default_pool_connect(state, headers, request).await;
        let reply = heard(reply).await;
        if !reply.status.is_success() || reply.body["configured"] != true {
            let own = reply.body["detail"].as_str().unwrap_or(POOL_NOT_CONNECTED);
            return Err(refused(Why::Conflict, own));
        }
        let said = match reply.body["connected"] == true {
            true => say!("server.the_default_hosting_pool_is_connected"),
            false => say!("server.this_home_already_uses_the_default_hosting"),
        };
        Ok(json!({"said": said}))
    }

    /// The service that a screen shows, if it and its apps are still the same.
    async fn service(&self, id: &str) -> Result<Value, Refusal> {
        let market = self.market().await?;
        let rows = market["services"].as_array().into_iter().flatten();
        let mut rows = rows.filter(|row| service_id(row) == id);
        let row = rows.next().cloned();
        row.ok_or_else(|| refused(Why::NotFound, SERVICE_CHANGED))
    }

    pub(super) async fn service_question(&self, asked: RemoveService) -> Result<Question, Refusal> {
        let row = self.service(&asked.id).await?;
        let word = row["word"].as_str().unwrap_or_default();
        let apps = users(&row);
        let mut says = Vec::new();
        if !apps.is_empty() {
            says.push(format!(
                say!("server.these_apps_are_removed_with_it_apps_their"),
                apps = apps.join(", ")
            ));
        }
        says.push(match asked.files {
            true => say!("server.its_files_are_deleted_nobody_can_bring_them").into(),
            false => say!("server.its_files_stay_on_this_computer").into(),
        });
        Ok(Question {
            title: format!(say!("server.remove_the_service_word"), word = word),
            says,
            yes: "Remove".into(),
            danger: true,
            passkey: None,
        })
    }

    pub(super) async fn remove_service(&self, asked: RemoveService) -> Result<Value, Refusal> {
        let row = self.service(&asked.id).await?;
        let body = json!({"service": row["service"], "bundle_cid": row["bundle_cid"],
            "delete_files": asked.files, "apps": row["used_by"]});
        let uri = "/api/apps/marketplace/capsules/remove-service";
        let reply = self.to_market(uri, &body).await;
        if reply.status == StatusCode::FORBIDDEN {
            let said = owner_only(&reply, OWNER_REMOVES_SERVICES);
            return Err(refused(Why::Denied, said));
        }
        let said = reply.body["message"].as_str().map(str::to_owned);
        if reply.status.is_success() {
            let said = said.unwrap_or_else(|| say!("server.the_service_is_removed").into());
            return Ok(json!({"said": said}));
        }
        let own = match reply.code() {
            "service_users_changed" => Some(SERVICE_CHANGED.to_string()),
            _ => said.filter(|said| !said.is_empty()),
        };
        Err(refused(
            Why::Conflict,
            own.unwrap_or_else(|| SERVICE_STAYS.into()),
        ))
    }

    /// The WebSpace that a screen shows, if it is still the same one.
    async fn webspace(&self, id: &str) -> Result<Value, Refusal> {
        let market = self.market().await?;
        let mut rows = market["webspaces"].as_array().into_iter().flatten();
        let row = rows.find(|row| webspace_id(row) == id).cloned();
        let changed = say!("server.this_webspace_changed_since_you_looked_look");
        row.ok_or_else(|| refused(Why::NotFound, changed))
    }

    pub(super) async fn webspace_question(&self, asked: ById) -> Result<Question, Refusal> {
        let row = self.webspace(&asked.id).await?;
        let name = row["title"].as_str().or(row["name"].as_str());
        Ok(Question {
            title: format!(
                say!("server.end_the_stay_of_name"),
                name = name.unwrap_or_default()
            ),
            says: vec![say!("server.everybody_keeps_what_they_put_into_it").into()],
            yes: "End its stay".into(),
            danger: true,
            passkey: None,
        })
    }

    pub(super) async fn remove_webspace(&self, asked: ById) -> Result<Value, Refusal> {
        let row = self.webspace(&asked.id).await?;
        let body = json!({"name": row["name"], "sha256": row["sha256"]});
        let uri = "/api/apps/marketplace/capsules/remove-webspace";
        let reply = self.to_market(uri, &body).await;
        if reply.status == StatusCode::FORBIDDEN {
            return Err(refused(Why::Denied, owner_only(&reply, OWNER_ENDS_STAYS)));
        }
        let said = |name: &str| reply.body[name].as_str().map(str::to_owned);
        match reply.status.is_success() {
            true => Ok(json!({"said": said("message").unwrap_or_default()})),
            false => {
                let why = said("error").or_else(|| said("message"));
                let why = why.filter(|why| !why.is_empty());
                Err(refused(
                    Why::Conflict,
                    why.unwrap_or_else(|| WEBSPACE_STAYS.into()),
                ))
            }
        }
    }

    /// The numbered copies of this person, as they are after the step. The rules
    /// are the register's, and a step is always made in the name of this person.
    pub(super) async fn copies(&self, step: Option<Value>) -> Result<Value, Refusal> {
        let body = match step {
            None => Bytes::new(),
            Some(mut step) => {
                if !step["step"].is_string() {
                    let said = say!("server.the_app_asked_for_something_home_does_not");
                    return Err(refused(Why::Invalid, said));
                }
                if let Some(named) = step["to"].as_str().map(str::to_owned) {
                    let now = self.register(Bytes::new()).await?;
                    let mut people = now["people"].as_array().into_iter().flatten();
                    let person = people.find(|person| {
                        person["id"]
                            .as_str()
                            .is_some_and(|id| person_id(id) == named)
                    });
                    let person = person.ok_or_else(|| {
                        refused(
                            Why::NotFound,
                            say!("server.this_person_is_no_longer_on_your_list_choose"),
                        )
                    })?;
                    step["to"] = person["id"].clone();
                }
                Bytes::from(step.to_string())
            }
        };
        let mut told = self.register(body).await?;
        for person in told["people"].as_array_mut().into_iter().flatten() {
            let id = person["id"].as_str().map(person_id);
            person["id"] = json!(id);
        }
        Ok(told)
    }

    async fn register(&self, body: Bytes) -> Result<Value, Refusal> {
        let (state, headers) = self.at();
        let reply = gateway_owned_copies::owned_copies(state, headers, body).await;
        let reply = heard(reply).await;
        let own = reply.body["message"].as_str().map(str::to_owned);
        match reply.status {
            StatusCode::NOT_FOUND => Err(refused(Why::NotFound, COPIES_OFF)),
            StatusCode::BAD_REQUEST => Err(refused(
                Why::Invalid,
                say!("server.the_app_asked_for_something_home_does_not"),
            )),
            _ => reply.ok(|_| match own {
                Some(own) => refused(Why::Conflict, own),
                None => refused(Why::Unavailable, COPIES_AWAY),
            }),
        }
    }
}
