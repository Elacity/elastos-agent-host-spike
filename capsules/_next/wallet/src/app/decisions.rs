//! What Wallet starts with Home, what it sends, its addresses, and what Home finished.

use super::*;

impl Wallet {
    /// Starts something that Home asks the person for, one at a time.
    pub(super) async fn begin<H: Home>(
        &mut self,
        operation: &str,
        params: Value,
        job: Job,
        home: &mut H,
    ) {
        if self.home_asks() {
            self.say("Answer the question that Home shows first.", Tone::Neutral);
            return;
        }
        match home.start(operation, params).await {
            Ok(task) => {
                // The page of a payment says so itself, and what follows.
                if !matches!(job, Job::Send { .. }) {
                    self.say("Home asks you to confirm.", Tone::Neutral);
                }
                self.tasks.insert(task, job);
            }
            // Refused before it began, so nothing happened.
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    pub(super) async fn allow<H: Home>(&mut self, home: &mut H) {
        let Some(ask) = self.access() else { return };
        self.begin(
            "allow-access",
            json!({"hosts": ask.hosts}),
            Job::Allow,
            home,
        )
        .await;
    }

    pub(super) async fn approve<H: Home>(&mut self, press: Option<u64>, home: &mut H) {
        let Some(Look::Asked(request)) = self.look.clone() else {
            return;
        };
        match request.way() {
            Way::Approve => {
                let params = json!({"id": request.request_id, "review_hash": request.review_hash});
                self.begin("approve", params, Job::Approve { request, press }, home)
                    .await;
            }
            Way::HandOver => {
                let params =
                    json!({"id": request.request_id, "payload_hash": request.payload_hash});
                self.begin("hand-over", params, Job::HandOver { request }, home)
                    .await;
            }
            Way::Elsewhere(_) => {
                let params = json!({"id": request.request_id});
                self.begin("hand-over", params, Job::HandOver { request }, home)
                    .await;
            }
            _ => {}
        }
    }

    pub(super) async fn reject<H: Home>(&mut self, press: Option<u64>, home: &mut H) {
        let Some(Look::Asked(request)) = self.look.clone() else {
            return;
        };
        if self.home_asks() {
            self.say("Answer the question that Home shows first.", Tone::Neutral);
            return;
        }
        match home.ask("reject", json!({"id": request.request_id})).await {
            Ok(answer) => {
                let put_away = answer["outcome"] == "dismissed";
                self.decide(
                    &request.request_id,
                    Decided {
                        status: "rejected",
                        put_away,
                    },
                );
                self.refresh(home).await;
                if put_away {
                    self.say(
                        "Request dismissed. This does not cancel the transaction in your wallet. Check \
your wallet before you make a new request.",
                        Tone::Neutral,
                    );
                } else {
                    self.say("Request rejected.", Tone::Good);
                    self.answered(&request, press, home).await;
                }
            }
            Err(why) if nobody_knows(why.why) => {
                self.say(
                    "Home gave no answer. Activity shows whether the request was rejected.",
                    Tone::Bad,
                );
                self.load_requests(home).await;
                self.count();
            }
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    pub(super) fn decide(&mut self, id: &str, decided: Decided) {
        self.decided.insert(id.into(), decided);
        self.waiting.retain(|request| request.request_id != id);
        if matches!(&self.look, Some(Look::Asked(request)) if request.request_id == id) {
            self.look = None;
            self.run += 1;
        }
    }

    // -- sending --

    pub(super) fn open_send(&mut self) {
        // The list is from before, and Home could not prepare a payment now.
        if self.unread {
            return;
        }
        if self.all.is_empty() {
            self.info(
                "Send",
                "Create or import a Wallet address before you send. You find both under Addresses.",
            );
            return;
        }
        let funded = self.sendable().filter(|it| it.funded().next().is_some());
        let funded: Vec<String> = funded.take(2).map(|it| it.key.clone()).collect();
        let one = (funded.len() == 1).then(|| funded[0].clone());
        let shown = self
            .shown()
            .filter(|it| it.cannot_send().is_none() && it.funded().next().is_some())
            .map(|it| it.key.clone());
        match shown.or(one) {
            Some(key) => self.pay_from(key),
            None => self.open(Sheet::SendFrom),
        }
    }

    /// One coin is no choice. Beside a balance that Home could not read it may
    /// not be the only one.
    pub(super) fn pay_from(&mut self, key: String) {
        let Some(address) = self.address(&key) else {
            return;
        };
        let (coins, incomplete) = (address.funded().count(), address.incomplete());
        self.open(Sheet::SendAsset { key });
        if coins == 1 && !incomplete {
            self.asset(0);
        }
    }

    pub(super) fn asset(&mut self, at: usize) {
        let Sheet::SendAsset { key } = &self.sheet else {
            return;
        };
        let key = key.clone();
        let chain = self
            .address(&key)
            .and_then(|address| address.funded().nth(at))
            .map(|asset| asset.chain.clone());
        if let Some(chain) = chain {
            self.open(Sheet::SendForm {
                key,
                chain,
                to: String::new(),
                amount: String::new(),
                problem: Problem::None,
            });
        }
    }

    /// Home prepares the payment first. Wallet shows all of it, and Home then
    /// signs exactly the shown one.
    pub(super) async fn prepare<H: Home>(&mut self, home: &mut H) {
        let Sheet::SendForm {
            key,
            chain: on,
            to,
            amount,
            problem,
        } = &mut self.sheet
        else {
            return;
        };
        let to_text = to.trim().to_string();
        let decimals = chain(on).map_or(18, |chain| chain.decimals);
        let amount_text = match text::typed_amount(amount, decimals) {
            Ok(amount) => amount,
            Err(why) => {
                *problem = Problem::Amount(why);
                self.focus = Some("send.amount");
                return;
            }
        };
        if !text::is_address(&to_text, on) {
            let why = format!("Enter an address on {}.", text::chain_name(on));
            *problem = Problem::To(why);
            self.focus = Some("send.to");
            return;
        }
        let (key, on) = (key.clone(), on.clone());
        let Some(address) = self.address(&key) else {
            return self.close();
        };
        let asset = address.assets.iter().find(|asset| asset.chain == on);
        let Some(account_id) = asset.map(|asset| asset.account_id.clone()) else {
            return self.close();
        };
        let payment = Payment {
            key,
            account_id,
            chain: on,
            to: to_text,
            amount: amount_text,
        };
        let front = self.front.take();
        self.close();
        self.front = front;
        self.look = Some(Look::Paying(Box::new(payment.clone()), Prepared::Waits));
        match home.start("prepare", payment.params()).await {
            Ok(task) => {
                self.tasks.insert(task, Job::Prepare { run: self.run });
            }
            Err(why) => self.write_again(payment, Problem::Payment(why.said)),
        }
    }

    pub(super) async fn pay<H: Home>(&mut self, home: &mut H) {
        let Some(Look::Paying(payment, Prepared::Shown { review_hash, .. })) = self.look.clone()
        else {
            return;
        };
        let payment = *payment;
        let mut params = payment.params();
        params["review_hash"] = json!(review_hash);
        self.begin("send", params, Job::Send { payment }, home)
            .await;
    }

    pub(super) fn may_have_left(&mut self, title: &str, text: &str, hash: &str) {
        self.look = None;
        self.said = Default::default();
        self.tell(title, text, hash, Lead::Activity);
    }

    // -- addresses --

    pub(super) async fn receive<H: Home>(&mut self, key: String, home: &mut H) {
        let Some(address) = self.address(&key) else {
            return;
        };
        let id = address.record().account_id.clone();
        self.open(Sheet::Receive {
            key,
            picture: None,
            problem: String::new(),
        });
        // The address stands there at once, and the code comes to it.
        match home.start("receive", json!({"id": id})).await {
            Ok(task) => {
                let run = self.run;
                self.tasks.insert(task, Job::Code { run });
            }
            Err(why) => self.code_failed(why.said),
        }
    }

    pub(super) fn code_failed(&mut self, why: String) {
        if let Sheet::Receive { problem, .. } = &mut self.sheet {
            *problem = why;
        }
    }

    /// The code is for the address that stands beside it, or it is not shown.
    pub(super) async fn take_code<H: Home>(
        &mut self,
        result: Result<Value, Refused>,
        home: &mut H,
    ) {
        #[derive(serde::Deserialize)]
        struct Code {
            address: String,
            code: Vec<String>,
        }
        let Sheet::Receive { key, .. } = &self.sheet else {
            return;
        };
        let name = format!("receive-{}", self.run);
        let shown = async {
            let code = result.and_then(read::<Code>)?;
            let same = self
                .address(key)
                .is_some_and(|it| it.address() == code.address);
            let png = qr::png(&code.code).filter(|_| same);
            let png = png.ok_or_else(|| Refused::invalid("Home gave no code for this address."))?;
            home.put_picture(&name, png).await
        }
        .await;
        match (shown, &mut self.sheet) {
            (Ok(()), Sheet::Receive { picture, .. }) => *picture = Some(name),
            (Ok(()), _) => {}
            (Err(why), _) => self.code_failed(why.said),
        }
    }

    pub(super) async fn row_opened<H: Home>(&mut self, list: &str, key: String, home: &mut H) {
        self.said = Default::default();
        match List::named(list) {
            // Marked with a press just now, or opened once more.
            Some(List::Addresses) if self.selected == key && !self.marked => {
                self.selected.clear();
            }
            Some(List::Addresses) => {
                self.marked = false;
                self.selected = key;
            }
            Some(List::Waiting) => self.look_at(&key, home).await,
            Some(List::Activity) => {
                let mut rows = self.pages.values().flatten();
                let found = rows.find(|request| request.request_id == key).cloned();
                let waits = self.waiting.iter().any(|it| it.request_id == key);
                match found {
                    Some(request) if request.unanswered || !waits => {
                        self.open(Sheet::Past(Box::new(request)));
                    }
                    _ => self.look_at(&key, home).await,
                }
            }
            Some(List::SendFrom) => {
                // Without a coin that page says why, and leads back to the others.
                self.pay_from(key);
            }
            _ => {}
        }
    }

    pub(super) async fn row_pressed<H: Home>(
        &mut self,
        list: &str,
        key: &str,
        item: &str,
        press: Option<u64>,
        home: &mut H,
    ) {
        self.said = Default::default();
        match List::named(list) {
            Some(List::Signers(_)) if item == "remove" => {
                let Some(line) = self.lines.iter().find(|line| line.key == key) else {
                    return;
                };
                let Some(account_id) = line.account_id.clone() else {
                    return;
                };
                let address = self.all.iter().find(|it| it.holds(&account_id));
                self.open(Sheet::Remove {
                    key: address.map(|it| it.key.clone()).unwrap_or_default(),
                    account_id,
                    name: line.name.clone(),
                    about: format!(
                        "{} · {}",
                        text::chain_name(&line.chain),
                        short(&line.address)
                    ),
                    built_in: line.built_in,
                });
            }
            Some(List::Addresses) => {
                let Some(address) = self.address(key) else {
                    return;
                };
                let (name, whole) = (address.name.clone(), address.address().to_string());
                let key = key.to_string();
                match item {
                    "show" => (self.marked, self.selected) = (false, key),
                    "rename" => self.open(Sheet::Rename { key, name }),
                    "receive-here" => self.receive(key, home).await,
                    "copy" => match home.copy(press, &whole).await {
                        Ok(()) => {}
                        Err(why) => self.say(why.said, Tone::Bad),
                    },
                    "default" => self.records(key, Choice::Default, home).await,
                    "key" => self.records(key, Choice::Key, home).await,
                    "delete" => self.open(Sheet::Delete { key }),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// One record goes on at once; several are a choice between their chains.
    pub(super) async fn records<H: Home>(&mut self, key: String, why: Choice, home: &mut H) {
        let Some(address) = self.address(&key) else {
            return;
        };
        if why == Choice::Key && !address.built_in() {
            self.info(
                "Recovery key",
                "Another wallet controls this address. You find its recovery key there.",
            );
            return;
        }
        let one = address.records.len() == 1;
        self.open(Sheet::Records { key, why });
        if one {
            self.record(0, home).await;
        }
    }

    pub(super) async fn record<H: Home>(&mut self, at: usize, home: &mut H) {
        let Sheet::Records { key, why } = self.sheet.clone() else {
            return;
        };
        let Some(address) = self.address(&key) else {
            return;
        };
        let Some(record) = address.records.get(at).cloned() else {
            return;
        };
        let name = address.name.clone();
        // Home lets a site use built-in addresses only.
        let sites = if record.is_built_in() || !is_evm(&record.chain_namespace) {
            ""
        } else {
            " Sites in Browser need a built-in address."
        };
        self.close();
        let id = json!({"id": record.account_id});
        if why == Choice::Key {
            return self.begin("show-key", id, Job::ShowKey, home).await;
        }
        match home.ask("default", id).await {
            Ok(_) => {
                self.refresh(home).await;
                self.say(
                    format!("{name} is now the default for {}.{sites}", purpose(&record)),
                    Tone::Good,
                );
            }
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    pub(super) async fn confirmed<H: Home>(&mut self, home: &mut H) {
        // Pressed twice, it is still done once.
        if self.working() {
            return;
        }
        self.said = Default::default();
        match self.sheet.clone() {
            Sheet::Create {
                kind: Some(kind),
                name,
            } => self.create(kind, name, home).await,
            Sheet::Rename { key, name } => self.rename(key, name, home).await,
            Sheet::Delete { key } => {
                let Some(address) = self.address(&key) else {
                    return self.close();
                };
                let left: VecDeque<String> = address
                    .records
                    .iter()
                    .map(|record| record.account_id.clone())
                    .collect();
                let name = address.name.clone();
                self.close();
                self.remove(
                    Removal {
                        name,
                        gone: 0,
                        of: left.len(),
                        left,
                        verb: "deleted",
                    },
                    home,
                )
                .await;
            }
            Sheet::Remove {
                account_id, name, ..
            } => {
                self.close();
                let left = VecDeque::from([account_id]);
                self.remove(
                    Removal {
                        name,
                        left,
                        gone: 0,
                        of: 1,
                        verb: "removed",
                    },
                    home,
                )
                .await;
            }
            Sheet::SendForm { .. } => self.prepare(home).await,
            // The word came for a page that is gone. What stands there now stays.
            _ => {}
        }
    }

    pub(super) async fn create<H: Home>(&mut self, kind: Kind, name: String, home: &mut H) {
        let (word, usual) = match kind {
            Kind::Evm => ("evm", "EVM address".to_string()),
            Kind::Bitcoin => ("bitcoin", self.next_name("Savings")),
        };
        let name = name.trim();
        let label = if name.is_empty() {
            usual
        } else {
            text::cut(name, 160)
        };
        match home
            .start("create", json!({"kind": word, "label": label}))
            .await
        {
            Ok(task) => {
                let run = self.run;
                self.tasks.insert(task, Job::Create { run, label });
            }
            Err(why) => self.say(why.said, Tone::Bad),
        }
    }

    /// `run` is the page that waits for it. A page that the person opened
    /// meanwhile stays.
    pub(super) async fn created<H: Home>(
        &mut self,
        run: u64,
        label: String,
        result: Result<Value, Refused>,
        home: &mut H,
    ) {
        let unsure = result.as_ref().is_err_and(|why| nobody_knows(why.why));
        if let (Err(why), false) = (&result, unsure) {
            // The form stays with the name in it.
            return self.say(why.said.clone(), Tone::Bad);
        }
        if run == self.run {
            self.close();
        }
        if unsure {
            self.tell(
                "No answer from Home",
                "The address may have been created. Look at your addresses before you create another one.",
                "",
                Lead::Nowhere,
            );
            return self.refresh(home).await;
        }
        self.new_kit("does not hold");
        self.refresh(home).await;
        self.say(format!("{label} created."), Tone::Good);
    }

    pub(super) fn next_name(&self, usual: &str) -> String {
        let taken = |name: &str| self.all.iter().any(|address| address.name == name);
        if !taken(usual) {
            return usual.into();
        }
        (2..)
            .map(|at| format!("{usual} {at}"))
            .find(|name| !taken(name))
            .unwrap_or(usual.into())
    }

    /// Each address has its own key, so this stays until the person closes it.
    pub(super) fn new_kit(&mut self, holds: &str) {
        self.tell(
            "Save a new Recovery Kit",
            format!("A Recovery Kit you saved before {holds} this address. {KIT}"),
            "",
            Lead::Kit,
        );
    }

    pub(super) async fn rename<H: Home>(&mut self, key: String, name: String, home: &mut H) {
        let label = name.trim().to_string();
        if label.is_empty() {
            return self.say("Enter a name for this address.", Tone::Bad);
        }
        let Some(address) = self.address(&key) else {
            return self.close();
        };
        let records: Vec<(String, String)> = address
            .records
            .iter()
            .map(|record| (record.account_id.clone(), record.chain_namespace.clone()))
            .collect();
        let mut done = Vec::new();
        for (id, namespace) in records {
            if let Err(why) = home.ask("rename", json!({"id": id, "label": label})).await {
                self.refresh(home).await;
                let on = text::chain_name(&namespace);
                let first = if done.is_empty() {
                    String::new()
                } else {
                    let done: Vec<&str> = done.iter().map(String::as_str).collect();
                    format!("Renamed on {}, not on {on}. ", joined(&done))
                };
                // Unknown is not "no".
                let unsure = if nobody_knows(why.why) {
                    format!(" It may have the new name on {on} all the same.")
                } else {
                    String::new()
                };
                return self.say(format!("{first}{}{unsure}", why.said), Tone::Bad);
            }
            done.push(text::chain_name(&namespace));
        }
        self.close();
        self.refresh(home).await;
        self.say(format!("{label} renamed."), Tone::Good);
    }

    pub(super) async fn remove<H: Home>(&mut self, mut removal: Removal, home: &mut H) {
        let Some(id) = removal.left.pop_front() else {
            return;
        };
        self.begin("remove", json!({"id": id}), Job::Remove(removal), home)
            .await;
    }

    pub(super) async fn removed<H: Home>(
        &mut self,
        mut removal: Removal,
        stopped: Option<Refused>,
        home: &mut H,
    ) {
        if stopped.is_none() {
            removal.gone += 1;
            if !removal.left.is_empty() {
                return self.remove(removal, home).await;
            }
        }
        // Say what Home did take away, then why it stopped.
        let Removal {
            name,
            gone,
            of,
            verb,
            ..
        } = &removal;
        let done = match *gone {
            0 => String::new(),
            gone if gone == *of => format!("{name} {verb}."),
            gone => format!("{gone} of {of} addresses {verb}."),
        };
        let (tone, why) = match stopped {
            None => (Tone::Good, String::new()),
            Some(why) if nobody_knows(why.why) => (
                Tone::Bad,
                "Home gave no answer. Look at your addresses again.".into(),
            ),
            Some(why) if done.is_empty() && why.why == Why::Denied => {
                (Tone::Neutral, format!("Nothing was {verb}. {}", why.said))
            }
            Some(why) => (Tone::Bad, why.said),
        };
        self.refresh(home).await;
        self.say(format!("{done} {why}").trim(), tone);
    }

    // -- what Home finished --

    pub(super) async fn ended<H: Home>(&mut self, task: u64, ending: Ending, home: &mut H) {
        let Some(job) = self.tasks.remove(&task) else {
            return;
        };
        let result = match ending {
            Ending::Done(_) => home.brought(task).await,
            Ending::Failed(why) => Err(why),
            Ending::Cancelled => Err(Refused::new(Why::Internal, "This was stopped.")),
        };
        match job {
            Job::Balances(batch) => {
                self.take_balances(batch, result);
                self.count();
                self.next_batches(home).await;
            }
            Job::Prices => {
                self.take_prices(result);
                self.count();
                self.after_worth(home).await;
            }
            Job::Create { run, label } => self.created(run, label, result, home).await,
            Job::Code { run } if run == self.run => self.take_code(result, home).await,
            Job::Code { .. } => {}
            Job::Look { id } => {
                let used = result.ok().and_then(|it| it["number_used"].as_bool());
                let seen = match used {
                    Some(true) => Seen::Something,
                    Some(false) => Seen::Nothing,
                    None => Seen::Failed,
                };
                self.seen_on_chain.insert(id, seen);
            }
            Job::NotSent { run } => self.ended_as_not_sent(run, result, home).await,
            Job::Prepare { run } if run == self.run => self.take_prepared(result),
            Job::Prepare { .. } => {}
            Job::Send { payment } => self.sent(payment, result, home).await,
            Job::Approve { request, press } => {
                self.approved(*request, press, result, home).await;
            }
            Job::HandOver { request } => self.approved(*request, None, result, home).await,
            Job::Connect { before } => match result {
                Ok(_) => {
                    crate::browser::connected(self);
                    self.refresh(home).await;
                    let new = |line: &&Line| {
                        let id = line.account_id.as_ref();
                        id.is_some_and(|id| !before.contains(id))
                    };
                    let new = self.lines.iter().find(new);
                    if let Some((method, key)) = new.map(|it| (it.method, it.key.clone())) {
                        self.arrive(List::Signers(method), key);
                    }
                    self.say("Your wallet is connected.", Tone::Good);
                }
                Err(why) => {
                    if nobody_knows(why.why) {
                        self.refresh(home).await;
                    }
                    crate::browser::failed(self, &why.said);
                    self.say(why.said, tone_of(why.why));
                }
            },
            Job::Remove(removal) => self.removed(removal, result.err(), home).await,
            Job::ShowKey => match result {
                Ok(_) => self.said = Default::default(),
                Err(why) => self.say(why.said, tone_of(why.why)),
            },
            Job::ImportKey => match result {
                Ok(_) => {
                    self.new_kit("may not hold");
                    self.refresh(home).await;
                    self.say("Wallet recovery key imported.", Tone::Good);
                }
                Err(why) => {
                    if nobody_knows(why.why) {
                        self.refresh(home).await;
                    }
                    self.say(why.said, tone_of(why.why));
                }
            },
            Job::Allow => match result {
                Ok(_) => {
                    self.needs = None;
                    self.balances
                        .retain(|_, balance| *balance != Balance::Refused);
                    self.refresh(home).await;
                    self.say("Allowed.", Tone::Good);
                }
                Err(why) => self.say(why.said, tone_of(why.why)),
            },
        }
        // The page in front was left alone while Home asked. Its address can have
        // gone since then, and what became of the job is still said.
        let became = self.said.0.clone();
        self.check_front();
        if !became.is_empty() && self.said.0 != became {
            let both = format!("{became} {}", self.said.0);
            self.say(both, Tone::Warning);
        }
    }

    pub(super) fn take_balances(
        &mut self,
        batch: Vec<(String, String)>,
        result: Result<Value, Refused>,
    ) {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct Row {
            chain_namespace: String,
            address: String,
            state: String,
            units: Option<String>,
            why: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Answer {
            balances: Vec<Row>,
        }
        let Ok(answer) = result.and_then(read::<Answer>) else {
            return self.not_known(batch);
        };
        let mut left: BTreeSet<_> = batch.into_iter().collect();
        for row in answer.balances {
            let key = data::balance_key(&row.chain_namespace, &row.address);
            // Only what was asked for: an answer adds no address.
            if !left.remove(&key) {
                continue;
            }
            let units = row.units.and_then(|units| units.parse().ok());
            let balance = match (row.state.as_str(), units) {
                ("known", Some(units)) => Balance::Known(units),
                ("refused", _) => Balance::Refused,
                _ => Balance::Unknown,
            };
            self.made_up |= row.why.as_deref() == Some("made_up_address");
            self.old.remove(&key);
            self.balances.insert(key, balance);
        }
        self.not_known(left.into_iter().collect());
    }

    pub(super) fn take_prices(&mut self, result: Result<Value, Refused>) {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct Answer {
            stale: bool,
            unavailable: bool,
            prices: Prices,
        }
        match result.and_then(read::<Answer>) {
            Ok(answer) => {
                self.prices = answer.prices;
                self.prices_old = answer.stale;
                self.prices_none = answer.unavailable;
            }
            Err(_) => {
                self.prices_old = true;
                self.prices_none = self.prices.is_empty();
            }
        }
    }

    pub(super) fn take_prepared(&mut self, result: Result<Value, Refused>) {
        #[derive(serde::Deserialize)]
        struct Answer {
            address: String,
            review: Review,
            review_hash: String,
            #[serde(default)]
            units: Option<String>,
            #[serde(default)]
            fee_units: Option<String>,
        }
        let Some(Look::Paying(payment, state)) = &mut self.look else {
            return;
        };
        // Home prepared nothing, and says why. The form comes back with it.
        let result = match result {
            Err(why) => {
                let payment = (**payment).clone();
                return self.write_again(payment, Problem::Payment(why.said));
            }
            Ok(answer) => read::<Answer>(answer),
        };
        let number = |text: Option<String>| text.and_then(|text| text.parse().ok());
        let payer = payment.account_id.clone();
        *state = match result {
            Ok(answer) if answer.review.fits() && !answer.review_hash.is_empty() => {
                Prepared::Shown {
                    address: answer.address,
                    review: answer.review,
                    review_hash: answer.review_hash,
                    units: number(answer.units),
                    fee: number(answer.fee_units),
                }
            }
            Ok(_) => {
                Prepared::Failed("Wallet cannot show this payment, so it cannot be sent.".into())
            }
            Err(why) => Prepared::Failed(why.said),
        };
        // The address that pays is the one the person chose.
        let own = self.all.iter().find(|address| address.holds(&payer));
        if let Some(Look::Paying(_, state @ Prepared::Shown { .. })) = &mut self.look {
            let Prepared::Shown { address, .. } = &*state else {
                return;
            };
            if !own.is_some_and(|own| own.address().eq_ignore_ascii_case(address)) {
                *state = Prepared::Failed("This payment is not from the address you chose.".into());
            }
        }
    }

    pub(super) async fn sent<H: Home>(
        &mut self,
        payment: Payment,
        result: Result<Value, Refused>,
        home: &mut H,
    ) {
        let unsure = "This payment may have been sent. Check Activity before you send again.";
        let hash = |answer: &Value| {
            answer["transaction_hash"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        match result {
            Ok(answer) if matches!(answer["state"].as_str(), Some("sent" | "pending")) => {
                self.again_soon(home);
                self.look = None;
                self.close();
                let hash = hash(&answer);
                if answer["state"] == "pending" {
                    self.said = Default::default();
                    self.tell(
                        PENDING_PAYMENT,
                        self.about_payment(&payment, "transfer"),
                        &hash,
                        Lead::Activity,
                    );
                    self.refresh(home).await;
                    return;
                }
                // It stays until the person closes it, also when Home cannot
                // read Activity now.
                self.tell(
                    "Transaction sent",
                    self.went(&payment),
                    &hash,
                    Lead::Activity,
                );
                self.refresh(home).await;
                let sent = if hash.is_empty() {
                    "Transaction sent.".to_string()
                } else {
                    format!("Transaction sent: {}", short(&hash))
                };
                self.say(sent, Tone::Good);
            }
            Ok(answer) => {
                self.again_soon(home);
                let text = format!("{unsure} {}", self.meant(&payment));
                self.may_have_left("Payment not confirmed", &text, &hash(&answer));
                self.refresh(home).await;
            }
            Err(why) if nobody_knows(why.why) => {
                self.again_soon(home);
                let text = format!("{unsure} {}", self.meant(&payment));
                self.may_have_left("Payment not confirmed", &text, "");
                self.refresh(home).await;
            }
            // Home prepares it again, and the person reads it again.
            Err(why) if why.why == Why::Conflict && !self.front_changed() => {
                self.look = Some(Look::Paying(Box::new(payment), Prepared::Failed(why.said)));
            }
            Err(why) => self.say(format!("Nothing was sent. {}", why.said), tone_of(why.why)),
        }
    }

    /// What a payment did, in words that need nothing beside them.
    pub(super) fn went(&self, payment: &Payment) -> String {
        self.about_payment(payment, "went")
    }

    pub(super) fn meant(&self, payment: &Payment) -> String {
        self.about_payment(payment, "was to go")
    }

    pub(super) fn about_payment(&self, payment: &Payment, verb: &str) -> String {
        let from = self.address(&payment.key).map_or(String::new(), |it| {
            format!(" from {} ({})", it.name, short(it.address()))
        });
        format!(
            "{} {} {verb}{from} to {} on {}.",
            payment.amount,
            coin_on(&payment.chain),
            payment.to,
            text::chain_name(&payment.chain)
        )
    }

    pub(super) async fn ended_as_not_sent<H: Home>(
        &mut self,
        run: u64,
        result: Result<Value, Refused>,
        home: &mut H,
    ) {
        let (said, tone) = match &result {
            Ok(_) => (
                "Ended as not sent. You can start it again in the app that asked for it.",
                Tone::Good,
            ),
            Err(why) if nobody_knows(why.why) => (
                "Home did not answer, so the request may be ended or not. Look at it again.",
                Tone::Bad,
            ),
            Err(_) => (
                "Nothing was ended. Your wallet may have answered meanwhile. Look at the request again.",
                Tone::Bad,
            ),
        };
        if run == self.run {
            self.close();
        }
        self.look = self.look.take().filter(|look| match look {
            Look::Asked(request) => !request.unanswered,
            Look::Paying(..) => true,
        });
        self.refresh(home).await;
        self.say(said, tone);
    }

    pub(super) fn again_soon<H: Home>(&mut self, home: &H) {
        let now = home.now_ms();
        self.due.extend(AFTER_A_PAYMENT.map(|later| now + later));
    }

    pub(super) async fn approved<H: Home>(
        &mut self,
        request: Request,
        press: Option<u64>,
        result: Result<Value, Refused>,
        home: &mut H,
    ) {
        let id = request.request_id.clone();
        match result {
            Ok(_) => {
                self.decide(
                    &id,
                    Decided {
                        status: "completed",
                        put_away: true,
                    },
                );
                self.refresh(home).await;
                let done = if request.is_access() {
                    "Address shared."
                } else {
                    "Request signed."
                };
                self.say(done, Tone::Good);
                if press.is_some() {
                    self.answered(&request, press, home).await;
                }
            }
            Err(why) if nobody_knows(why.why) => {
                let text = if request.is_access() {
                    "The address may have been shared. Check Activity before you start a new request."
                } else {
                    "This request may have been signed. Check Activity before you start a new one."
                };
                // Somebody who reads or writes something else meanwhile stays there.
                let elsewhere = self.look.take().filter(|look| match look {
                    Look::Asked(now) => now.request_id != id,
                    Look::Paying(..) => true,
                });
                self.may_have_left("No answer from Home", text, "");
                self.look = elsewhere;
                self.refresh(home).await;
            }
            Err(why) => {
                let here = self.sheet == Sheet::None
                    && matches!(&self.look, Some(Look::Asked(now)) if now.request_id == id);
                if why.why == Why::Conflict && here {
                    self.look_at(&id, home).await;
                } else {
                    // Another wallet can have ended it with its no.
                    self.load_requests(home).await;
                    self.count();
                }
                self.say(why.said, tone_of(why.why));
            }
        }
    }

    // -- lists --

    pub(super) async fn rows_wanted<H: Home>(
        &mut self,
        id: &str,
        version: u64,
        first: u32,
        count: u32,
        home: &mut H,
    ) {
        let Some(list) = List::named(id) else { return };
        if !self.lists.is_now(list, version) {
            return;
        }
        let end = first
            .saturating_add(count.min(1_000))
            .min(self.length(list));
        if list == List::Activity && !self.load_pages(first, end, home).await {
            return;
        }
        self.lists.wanted(list, first..end);
        self.put_changed(home).await;
    }

    pub(super) async fn load_pages<H: Home>(&mut self, first: u32, end: u32, home: &mut H) -> bool {
        for page in first / PAGE..=end.saturating_sub(1) / PAGE {
            if self.pages.contains_key(&page) || first >= end {
                continue;
            }
            let part = json!({"from": page * PAGE, "max": PAGE});
            match home.ask("requests", part).await.and_then(read::<Requests>) {
                Ok(list) if list.ready && list.total == self.total => {
                    let mut requests = list.requests;
                    requests
                        .iter_mut()
                        .for_each(|request| self.apply_decision(request));
                    self.update_payments(&requests);
                    self.pages.insert(page, requests);
                }
                // The list moved on: Home asks again for the new version.
                Ok(list) if list.ready => {
                    self.total = list.total;
                    self.pages.clear();
                    self.lists.renew(List::Activity);
                    return false;
                }
                Ok(_) => {
                    self.say("Wallet could not load your requests.", Tone::Bad);
                    return false;
                }
                Err(why) => {
                    self.say(why.said, Tone::Bad);
                    return false;
                }
            }
        }
        true
    }

    pub fn length(&self, list: List) -> u32 {
        let count = match list {
            List::Addresses => self.all.len(),
            List::Waiting => self.waiting.len(),
            List::Activity => self.total as usize,
            List::SendFrom => self.sendable().count(),
            List::CannotSend => self.all.len() - self.sendable().count(),
            List::Signers(method) => self
                .lines
                .iter()
                .filter(|line| line.method == method)
                .count(),
        };
        count.min(elastos_frame_rules::v3::MAX_ROWS as usize) as u32
    }

    /// Sends the rows that Home shows and that read differently now.
    pub async fn put_changed<H: Home>(&mut self, home: &mut H) {
        let mut lists = std::mem::take(&mut self.lists);
        for part in lists.changed(|list, places| self.rows(list, places)) {
            // Home asks again for a part it did not take.
            let _ = home.put_rows(part).await;
        }
        self.lists = lists;
    }

    // -- what Wallet needs from an owner --

    pub fn access(&self) -> Option<Access> {
        let needs = self.needs.as_ref()?;
        let networks: BTreeSet<&str> = self
            .balances
            .iter()
            .filter(|(_, balance)| **balance == Balance::Refused)
            .map(|((namespace, _), _)| network(namespace))
            .collect();
        let hosts = |purpose: &str| -> Vec<&str> {
            let mut hosts: Vec<&str> = needs
                .needs
                .iter()
                .filter(|need| need.purpose == purpose)
                // Never for a chain that this person does not use.
                .filter(|need| {
                    purpose != "balances"
                        || need
                            .network
                            .as_deref()
                            .is_some_and(|name| networks.contains(name))
                })
                .map(|need| need.host.as_str())
                .collect();
            hosts.sort_unstable();
            hosts.dedup();
            hosts
        };
        let (balances, prices) = (hosts("balances"), hosts("prices"));
        if balances.is_empty() && prices.is_empty() {
            return None;
        }
        let mut wants = Vec::new();
        let mut what = Vec::new();
        if !balances.is_empty() {
            what.push("balances");
            wants.push(format!("check balances at {}", joined(&balances)));
        }
        if !prices.is_empty() {
            what.push("prices");
            let verb = if self.prices.is_empty() {
                "show prices"
            } else {
                "get new prices"
            };
            wants.push(format!("{verb} from {}", joined(&prices)));
        }
        let text = if needs.can_allow {
            let sent = if balances.is_empty() {
                ""
            } else {
                " Each time you open Wallet, it sends your wallet addresses there to check balances."
            };
            format!(
                "Wallet needs your permission to {}.{sent}",
                wants.join(", and to ")
            )
        } else {
            format!(
                "Wallet cannot check {} yet. An owner of this Home can allow it in Wallet.",
                joined(&what)
            )
        };
        let mut all: Vec<String> = balances
            .iter()
            .chain(&prices)
            .map(|it| it.to_string())
            .collect();
        all.sort_unstable();
        all.dedup();
        Some(Access {
            text,
            hosts: all,
            can_allow: needs.can_allow,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    pub text: String,
    pub hosts: Vec<String>,
    pub can_allow: bool,
}

/// Home's name for the place that knows the balances of a chain.
pub(super) fn network(namespace: &str) -> &'static str {
    match namespace {
        text::ESC => "esc-mainnet",
        text::BASE => "base-mainnet",
        BITCOIN => "btc-mainnet",
        _ => "",
    }
}

pub(super) fn joined(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).into(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The person said no: that is no fault.
pub(super) fn tone_of(why: Why) -> Tone {
    if why == Why::Denied {
        Tone::Neutral
    } else {
        Tone::Bad
    }
}

pub fn purpose(record: &data::Account) -> &'static str {
    if record.chain_namespace == BITCOIN {
        "Bitcoin signing"
    } else {
        "transactions"
    }
}

pub fn coin_on(namespace: &str) -> &'static str {
    chain(namespace).map_or(if is_evm(namespace) { "coins" } else { "" }, |chain| {
        chain.coin
    })
}
