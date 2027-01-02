//! Models, apps, passes, copies and the items that a person buys.

use super::*;

impl Market {
    // -- places ----------------------------------------------------------

    pub fn go(&mut self, place: Place) {
        let off = place == Place::Media && !self.protected;
        let off = off || place == Place::Copies && !self.numbered;
        let place = if off { Place::Discover } else { place };
        if self.place != place {
            self.in_view.clear();
            self.group = None;
            self.status = None;
            self.counting = false;
        }
        self.place = place;
        self.in_main = true;
        self.close();
        self.look_here();
    }

    pub(super) fn show_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.in_view.clear();
            self.counting = false;
        }
        self.group = None;
        self.look_here();
    }

    pub(super) fn close(&mut self) {
        self.sheet = None;
        self.model_said = None;
        self.model_due = None;
        self.model_lost = false;
        self.fee_said.clear();
    }

    pub(super) fn show_wanted_model(&mut self) {
        let wanted = self.wanted_model.as_deref();
        if let Some(id) = wanted
            .and_then(|id| self.model(id))
            .map(|model| model.id.clone())
        {
            self.wanted_model = None;
            self.show_model(id);
        }
    }

    pub(super) fn show_model(&mut self, id: String) {
        self.close();
        self.sheet = Some(Sheet::Model(id.clone()));
        self.model_fails = (0, 0);
        self.watch_model();
        // It may have been removed in System, or got in another window, since the list was read.
        self.look_at_model(id);
    }

    // -- models ----------------------------------------------------------

    pub(super) fn look_at_model(&mut self, id: String) {
        self.model_due = None;
        self.model_lost = false;
        self.model_turn += 1;
        let want = Want::Model {
            id: id.clone(),
            presses: self.model_presses,
            turn: self.model_turn,
        };
        self.ask(want, "model", json!({"id": id}));
    }

    /// Looks again soon while something about the open model moves.
    pub(super) fn watch_model(&mut self) {
        let Some(Sheet::Model(id)) = &self.sheet else {
            return;
        };
        let Some(model) = self.model(id) else { return };
        let (id, runtime) = (model.id.clone(), model.runtime.clone());
        let finishing = runtime.phase(false) == store::Phase::Finishing;
        match &self.finishing {
            _ if !finishing => self.finishing = None,
            Some((of, _)) if *of == id => {}
            _ => self.finishing = Some((id, self.now)),
        }
        let fails = self.model_fails.0;
        let wait = (LOOK_AT_MODEL << fails.min(8)).min(MOST_MODEL_WAIT);
        // A look that got no answer is made again: what stands there may be an old state.
        let moves = (runtime.moves() || fails > 0) && !self.model_busy && !self.model_lost;
        self.model_due = moves.then_some(self.now + wait);
    }

    /// Finishing has taken so long that the person may try again.
    pub fn finishing_late(&self, id: &str) -> bool {
        let since = self.finishing.as_ref().filter(|(of, _)| of == id);
        since.is_some_and(|(_, since)| self.now.saturating_sub(*since) >= FINISHING_FOR)
    }

    /// `looked` is the place of a look among the questions. The answer to a press has none.
    pub(super) fn model_answered(
        &mut self,
        id: &str,
        result: Result<Value, Refused>,
        looked: Option<u64>,
    ) {
        let pressed = looked.is_none();
        if pressed {
            self.model_busy = false;
            self.model_presses += 1;
        }
        let runtime = result.map(|answer| Runtime::read(&answer["runtime"]));
        match runtime {
            Ok(Some(runtime)) => {
                self.model_turn += u64::from(pressed);
                let heard = looked.unwrap_or(self.model_turn);
                self.model_heard.insert(id.into(), heard);
                self.model_fails = (0, 0);
                self.model_lost = false;
                if pressed {
                    self.model_said = None;
                }
                let models = self.models.here.iter_mut().flatten();
                if let Some(model) = models.into_iter().find(|model| model.id == id) {
                    model.runtime = runtime;
                }
            }
            Err(refused) if pressed => self.model_said = Some(refused.said),
            _ => {
                let (fails, since) = self.model_fails;
                let since = if fails == 0 { self.now } else { since };
                self.model_fails = (fails + 1, since);
                let long = self.now.saturating_sub(since) >= MODEL_GIVES_UP;
                self.model_lost = fails + 1 >= 5 && long || pressed;
            }
        }
        self.watch_model();
    }

    /// Opens a model in Assistant. A model that is used stays on this Home,
    /// so Home keeps it first.
    pub(super) fn use_model(&mut self, id: &str, press: Option<u64>) {
        let Some(model) = self.model(id) else { return };
        if !model.runtime.ready {
            return;
        }
        if model.runtime.kept {
            self.start_assistant(id, press);
            return;
        }
        self.model_busy = true;
        let want = Want::OpenModel {
            id: id.into(),
            press,
        };
        self.ask_first(want, "keep-model", json!({"id": id, "keep": true}));
    }

    pub(super) fn start_assistant(&mut self, id: &str, press: Option<u64>) {
        let Some(model) = self.model(id) else { return };
        let mut start = json!({"model_cid": model.id});
        if let Some(offer) = &model.runtime.offer {
            start["offer_id"] = json!(offer);
        }
        self.close();
        self.open_app(press, "assistant", start);
    }

    // -- apps ------------------------------------------------------------

    pub(super) fn open_installed(&mut self, id: &str, press: Option<u64>) {
        let Some(opens) = self.app(id).and_then(|app| app.opens.clone()) else {
            return;
        };
        self.close();
        self.open_app(press, &opens.app, opens.start);
    }

    pub(super) fn install(&mut self, id: &str) {
        let Some(offer) = self
            .offer(id)
            .filter(|offer| offer.verb().is_some() && offer.can_come())
        else {
            return;
        };
        // Whoever holds no pass sees its price first.
        let held = matches!(self.passes.get(id), Some(Pass::Held));
        if offer.sells() && !held {
            return self.show_offer(id);
        }
        let first = if offer.sells() {
            match self.has_copies(offer) {
                true => "You have a copy. ",
                false => "You have the pass. ",
            }
        } else {
            ""
        };
        if self.installing.is_some() {
            return;
        }
        let name = offer.name.clone();
        // The offer can leave the list before Home answers.
        let update = (offer.state == store::OfferState::Update)
            .then(|| format!("Update for {name} ({})", offer.version));
        let sheet = matches!(&self.sheet, Some(Sheet::Offer(open)) if open == id);
        if sheet || first.is_empty() {
            self.close();
        }
        self.installing = Some(id.into());
        self.say(format!("{first}Home asks you about {name}."));
        let want = Want::Install {
            id: id.into(),
            update,
        };
        self.ask_first(want, "install", json!({"id": id}));
    }

    pub(super) fn remove(&mut self, id: &str) {
        let Some(app) = self.app(id).filter(|app| app.removable) else {
            return;
        };
        if self.removing.is_some() {
            return;
        }
        let id = app.id.clone();
        self.close();
        self.removing = Some(id.clone());
        self.ask_first(Want::Remove(id.clone()), "remove", json!({"id": id}));
    }

    pub(super) fn show_offer(&mut self, id: &str) {
        if self.offer(id).is_none() {
            return;
        }
        // A fresh price cannot settle a lost reply.
        let held = matches!(self.passes.get(id), Some(Pass::Held));
        if self
            .presses
            .get(id)
            .is_some_and(|(_, press)| press.over && (press.refused.is_some() || held))
        {
            self.presses.remove(id);
        }
        self.close();
        self.sheet = Some(Sheet::Offer(id.into()));
        self.look_at_pass(id);
    }

    /// Only Home's answer to the last look has a price to press.
    pub(super) fn look_at_pass(&mut self, id: &str) {
        if self.offer_shown(id).is_some_and(Offer::sells) {
            self.passes.remove(id);
            self.look_at_pass_again(id);
        }
    }

    /// What stands there stays until the answer, and its price can be pressed:
    /// Home sells on no other terms than those that the person saw.
    pub(super) fn look_at_pass_again(&mut self, id: &str) {
        if !self.offer_shown(id).is_some_and(Offer::sells) {
            return;
        }
        let look = self.pass_looks.entry(id.into()).or_default();
        *look += 1;
        let look = *look;
        self.ask_first(Want::Pass(id.into(), look), "pass", json!({"id": id}));
    }

    /// Older looks are over. The same answer again leaves its button as it is.
    pub(super) fn pass_seen(&mut self, id: String, look: u64, pass: Pass) {
        if self.pass_looks.get(&id) != Some(&look) || self.passes.get(&id) == Some(&pass) {
            return;
        }
        self.pass_from.insert(id.clone(), look);
        self.passes.insert(id, pass);
    }

    /// The name of the look whose price stands on the sheet.
    pub fn pass_look(&self, id: &str) -> u64 {
        self.pass_from.get(id).copied().unwrap_or_default()
    }

    /// `button`: the look that the price is from, and which price; or "go-on".
    pub(super) fn buy_pass(&mut self, id: &str, button: &str) {
        let running = self.presses.get(id).is_some_and(|(_, press)| !press.over);
        let offer = self.offer_shown(id).filter(|_| !running && self.owner);
        let Some(offer) = offer.cloned() else {
            return;
        };
        let terms = match self.passes.get(id) {
            Some(Pass::Buying {
                mine: true,
                terms: Some(terms),
                ..
            }) if button == "go-on" => terms.clone(),
            // An offer that ended has no price.
            Some(Pass::Offered { offers, .. }) if self.offer(id).is_some_and(Offer::can_come) => {
                let own = format!("{}-", self.pass_look(id));
                let place = button
                    .strip_prefix(&own)
                    .and_then(|place| place.parse().ok());
                match place.and_then(|place: usize| offers.get(place)) {
                    Some(terms) => terms.clone(),
                    None => return,
                }
            }
            _ => return,
        };
        let mut press = Press::new(terms, self.now + PURCHASE_FOR);
        // Continue goes on with a purchase Home already kept.
        press.recorded = button == "go-on";
        self.presses.insert(id.into(), (offer, press));
        self.ask_about_pass(id);
    }

    /// Home keeps the purchase, so this only asks again until it ends.
    pub(super) fn ask_about_pass(&mut self, id: &str) {
        let Some((_, press)) = self.presses.get_mut(id) else {
            return;
        };
        press.due = None;
        if self.now >= press.until {
            return self.pass_answered(id, pass::Said::Lost);
        }
        let ask = press.ask(id);
        self.ask_first(Want::BuyPass(id.into()), "buy-pass", ask);
    }

    pub(super) fn pass_answered(&mut self, id: &str, said: pass::Said) {
        let now = self.now;
        let Some((_, press)) = self.presses.get_mut(id) else {
            return;
        };
        match said {
            pass::Said::Held => {
                self.presses.remove(id);
                // Older looks are over.
                *self.pass_looks.entry(id.into()).or_default() += 1;
                self.passes.insert(id.into(), Pass::Held);
                let Some(offer) = self.offer(id) else {
                    if matches!(&self.sheet, Some(Sheet::Offer(open)) if open == id) {
                        self.close();
                    }
                    return self.say("You have the pass. This app is no longer offered.");
                };
                if self.installing.is_some() {
                    let mut message = format!("You have the pass for {}.", offer.name);
                    if let Some(verb) = offer.verb().filter(|_| offer.can_come()) {
                        message.push_str(&format!(
                            " Press {verb} on this offer when the other task ends."
                        ));
                    }
                    self.say(message);
                } else {
                    self.install(id);
                }
            }
            pass::Said::Waits(stage) if now < press.until => {
                press.waits(stage, (now + LOOK_AT_PURCHASE).min(press.until));
            }
            pass::Said::Refused(refusal) => {
                (press.over, press.refused) = (true, Some(refusal));
                self.look_at_pass(id);
            }
            // Nobody knows what became of this press, or it takes long. If it
            // ended, the same request would buy anew: Home is only asked what
            // is so.
            pass::Said::Waits(_) | pass::Said::Lost => {
                press.over = true;
                self.look_at_pass(id);
            }
        }
    }

    pub(super) fn ask_publisher(&mut self, id: &str) {
        let known = self.app(id).is_some_and(App::needs_publisher);
        if !known || self.asking_publisher.is_some() {
            return;
        }
        self.close();
        self.asking_publisher = Some(id.into());
        self.say("Home asks if you trust this publisher. The app opens again when you agree.");
        self.ask_first(
            Want::AskPublisher(id.into()),
            "ask-publisher",
            json!({"id": id}),
        );
    }

    pub(super) fn remove_service(&mut self, id: &str, files: bool) {
        if self.service(id).is_some() && !std::mem::replace(&mut self.removing_service, true) {
            self.close();
            let ask = json!({"id": id, "files": files});
            self.ask_first(Want::RemoveService, "remove-service", ask);
        }
    }

    pub(super) fn end_stay(&mut self, id: &str) {
        if self.webspace(id).is_some() && !std::mem::replace(&mut self.ending_stay, true) {
            self.close();
            self.ask_first(Want::EndStay, "remove-webspace", json!({"id": id}));
        }
    }

    // -- numbered copies --------------------------------------------------

    pub(super) fn copies_are(&mut self, now: Copies) {
        for copy in &now.all {
            if !self.copy_keys.iter().any(|old| old.is(copy)) {
                self.copy_keys.push(copy.clone());
            }
        }
        // The sheet shows the copy as it is now. What the person typed stays.
        if let Some(Sheet::Copy(open)) = &mut self.sheet {
            if let Some(copy) = now.now(open) {
                **open = copy.clone();
            }
        }
        for draft in self.drafts.values_mut() {
            now.fit(draft);
        }
        self.copies.here = Some(now);
        self.copies.problem = None;
    }

    pub(super) fn copy_step(&mut self, step: Value, done: &'static str) {
        if !std::mem::replace(&mut self.copy_busy, true) {
            self.close();
            self.ask_first(Want::CopyStep(done), "copy-step", step);
        }
    }

    pub(super) fn copy_pressed(&mut self, key: &str, button: &str) {
        let Some(copy) = self.copy_at(key).cloned() else {
            return;
        };
        // The button names the terms that the person saw.
        if copy.button().0 != button {
            return;
        }
        match copy.step() {
            Some((step, done)) => self.copy_step(step, done),
            None => self.show_copy(copy),
        }
    }

    pub(super) fn show_copy(&mut self, copy: Copy) {
        let (Some(copies), copies::State::Yours { may, .. }) = (&self.copies.here, &copy.state)
        else {
            return;
        };
        let draft = copies.draft(may);
        self.drafts.entry(self.copy_key(&copy)).or_insert(draft);
        self.close();
        self.sheet = Some(Sheet::Copy(Box::new(copy)));
    }

    /// The draft of the copy whose sheet is open.
    pub(super) fn draft(&mut self, change: impl FnOnce(&mut Draft)) {
        let Some(Sheet::Copy(copy)) = &self.sheet else {
            return;
        };
        let key = self.copy_key(copy);
        if let Some(draft) = self.drafts.get_mut(&key) {
            change(draft);
            draft.problem.clear();
            if let Some(copies) = &self.copies.here {
                copies.fit(draft);
            }
        }
    }

    pub(super) fn offer_copy(&mut self, fields: &[FormValue]) {
        let Some(Sheet::Copy(copy)) = self.sheet.clone() else {
            return;
        };
        let key = self.copy_key(&copy);
        let Some(draft) = self.drafts.get_mut(&key) else {
            return;
        };
        // A selection can still be on its way when the form arrives. Only
        // send the offer whose kind, recipient and duration were displayed.
        let minutes = draft.minutes.to_string();
        for field in fields {
            let shown = match field.id.as_str() {
                "copy-kind" => draft.kind.as_str(),
                "copy-to" => draft.to.as_str(),
                "copy-minutes" => minutes.as_str(),
                _ => continue,
            };
            if !matches!(&field.value, Input::Chosen(keys)
                if keys.len() == 1 && keys[0] == shown)
            {
                draft.problem = "Check the offer and choose who gets it before you send it.".into();
                return;
            }
        }
        match copy.offer(draft) {
            Ok(step) => {
                let done = match draft.kind.as_str() {
                    "sale" => "The copy is for sale.",
                    _ => "The offer is made. The other person finds it in Marketplace.",
                };
                self.copy_step(step, done);
            }
            Err(problem) => draft.problem = problem.into(),
        }
    }

    // -- items -----------------------------------------------------------

    pub(super) fn read_listing(&mut self, asset: &str, details: bool) {
        if self.reading.insert(asset.into()) {
            let (ledger, token) = asset.split_once('|').unwrap_or_default();
            let start = json!({"item": {"ledger": ledger, "token_id": token}});
            let want = Want::Offers1 {
                asset: asset.into(),
                details,
            };
            self.ask_first(want, "item", json!({"start": start}));
        }
    }

    pub(super) fn show_listing(&mut self, listing: Listing, details: bool) {
        // A purchase that Home named can outlive every offer of the market, so
        // it stays for this account and asset. One without a seller ends with a
        // new look: if it goes on, Home says so again.
        let deal = listing.deal();
        let named = self.recorded.get(&deal).is_some_and(Option::is_some);
        if !named || listing.access != Access::Available {
            self.recorded.remove(&deal);
        }
        self.close();
        let listing = Box::new(listing);
        self.sheet = Some(Sheet::Listing {
            listing,
            details,
            changed: None,
        });
    }

    /// `own`: it stands in the person's own field, and not in the start value.
    pub(super) fn add_by_link(&mut self, typed: &str, own: bool) {
        let typed = words::cut(typed.trim(), 4_096);
        if own {
            self.link.clone_from(&typed);
        }
        let Some(start) = media::start(&typed) else {
            self.link_failed(&typed, own, "That does not look like a listing link.");
            return;
        };
        self.link_problem.clear();
        if !std::mem::replace(&mut self.adding, true) {
            let ask = json!({"start": start});
            self.ask_first(Want::Link { start, typed, own }, "item", ask);
        }
    }

    /// The link stays where the person can correct it, and never takes the
    /// place of one that they typed.
    pub(super) fn link_failed(&mut self, typed: &str, own: bool, why: &str) {
        if !own && !self.link.is_empty() {
            return self.complain(why);
        }
        if !own {
            self.link = typed.into();
        }
        self.link_problem = why.into();
    }

    /// The link that opened this app, as soon as Home said what it has.
    pub(super) fn follow_wanted_link(&mut self) {
        if self.right != Right::Yes || self.apps.here.is_none() || self.adding {
            return;
        }
        let Some(link) = self.wanted_link.take() else {
            return;
        };
        if !self.protected {
            return self.complain(
                "This listing cannot be shown. Protected content is turned off on this Home.",
            );
        }
        self.go(Place::Media);
        self.show_tab(Tab::Explore);
        self.add_by_link(&link, false);
    }

    /// The person still looks at Media, and at nothing in front of it. Otherwise
    /// they went on, and a listing that comes late stays away.
    pub(super) fn waits_for_link(&self) -> bool {
        self.place == Place::Media && self.sheet.is_none()
    }

    pub(super) fn open_item(&mut self, mint: &str, viewer: Viewer, press: Option<u64>) {
        self.close();
        self.open_app(press, viewer.app(), json!({"mint_id": mint}));
    }

    /// The purchase of this item that goes on, here or by Home's record: its
    /// seller, and the terms that Home wrote down.
    pub fn running(&self, listing: &Listing) -> Option<(Option<String>, Option<Terms>)> {
        let deal = listing.deal();
        if let Some(buying) = self.buying.get(&deal) {
            return Some((Some(buying.seller.clone()), buying.terms.clone()));
        }
        let recorded = self.recorded.get(&deal)?;
        Some((
            recorded.as_ref().map(|terms| terms.seller.clone()),
            recorded.clone(),
        ))
    }

    pub(super) fn buy_held(&mut self, mint: &str) {
        if self
            .item(mint)
            .is_some_and(|item| item.access != Access::Available)
        {
            self.close();
            return;
        }
        if let Some(buying) = self.buying.get(mint).filter(|buying| buying.wait.is_some()) {
            match (buying.lost, buying.paused) {
                // Home's list says what became of it.
                (true, _) => self.look_mine(),
                (_, true) => self.go_on(mint),
                _ => {}
            }
            return;
        }
        self.close();
        let buying = self.purchase(String::new(), json!({"mint_id": mint}));
        self.buying.insert(mint.into(), buying);
        self.ask_about_purchase(mint);
    }

    /// Closes the sheet of an item of this Home when its terms are others now:
    /// the person agrees to what stands there, and to nothing else.
    pub(super) fn terms_of_sheet(&mut self) {
        let Some(Sheet::Buy { mint, terms }) = &self.sheet else {
            return;
        };
        let now = self.item(mint).map(Item::terms);
        if now.as_ref() != Some(terms) {
            self.close();
            self.say("The seller changed the terms. Press Buy to see the new ones.");
        }
    }

    pub(super) fn buy_offer(&mut self, seller: &str) {
        let Some(Sheet::Listing { listing, .. }) = &self.sheet else {
            return;
        };
        let deal = listing.deal();
        if let Some(buying) = self.buying.get(&deal) {
            // One purchase of an item at a time, and this one goes on with the
            // request that it began with.
            if buying.paused && buying.seller == seller {
                self.go_on(&deal);
            }
            return;
        }
        if listing.unsure() || listing.access != Access::Available || listing.keys_away {
            return;
        }
        let running = self.running(listing);
        let recorded = running.as_ref().and_then(|(_, terms)| terms.clone());
        let terms = match recorded {
            // Only the recorded purchase can go on, and only on its own terms.
            Some(terms) if terms.seller == seller => terms,
            Some(_) => return,
            None if running.is_some() => return,
            None => {
                let live = |terms: &&Terms| terms.seller == seller && !terms.gone;
                let Some(terms) = listing.offers.iter().find(live) else {
                    return;
                };
                terms.clone()
            }
        };
        let of = (
            listing.name.asset(),
            listing.name.chain.clone(),
            listing.account.clone(),
        );
        let request = listing.purchase(&terms);
        let buying = Buying {
            terms: Some(terms),
            of: Some(of),
            ..self.purchase(seller.into(), request)
        };
        self.buying.insert(deal.clone(), buying);
        self.ask_about_purchase(&deal);
    }

    pub(super) fn purchase(&self, seller: String, request: Value) -> Buying {
        Buying {
            seller,
            wait: Some(Wait::default()),
            paused: false,
            lost: false,
            terms: None,
            due: None,
            until: self.now + PURCHASE_FOR,
            request,
            asking: false,
            of: None,
        }
    }

    /// The person asks how a purchase stands that this app no longer looks at by
    /// itself.
    pub(super) fn go_on(&mut self, key: &str) {
        let until = self.now + PURCHASE_FOR;
        let Some(buying) = self.buying.get_mut(key) else {
            return;
        };
        (buying.paused, buying.lost, buying.until) = (false, false, until);
        self.status = None;
        self.ask_about_purchase(key);
    }

    /// Asking again goes on with the purchase that Home holds. It never makes
    /// a second one while Home says that it waits.
    pub(super) fn ask_about_purchase(&mut self, key: &str) {
        let Some(buying) = self.buying.get_mut(key) else {
            return;
        };
        buying.due = None;
        if self.now >= buying.until {
            let wait = buying.wait.clone().unwrap_or_default();
            return self.purchase_waits(key, wait);
        }
        if std::mem::replace(&mut buying.asking, true) {
            return;
        }
        let request = buying.request.clone();
        let want = match &buying.of {
            None => Want::BuyHeld(key.into()),
            Some((asset, ..)) => Want::BuyOffer {
                deal: key.into(),
                asset: asset.clone(),
                seller: buying.seller.clone(),
            },
        };
        self.ask_first(want, "buy", request);
    }

    /// The purchase waits. When its time in this app is over, or when only the
    /// person's own wallet knows more, it is still Home's, and a press asks how
    /// it stands.
    pub(super) fn purchase_waits(&mut self, key: &str, wait: Wait) {
        let now = self.now;
        let Some(buying) = self.buying.get_mut(key) else {
            return;
        };
        let late = now >= buying.until;
        buying.paused |= late || wait.stage == Stage::Wallet;
        buying.wait = Some(wait);
        buying.due = (!buying.paused).then_some((now + LOOK_AT_PURCHASE).min(buying.until));
        if late {
            self.say("This purchase is still settling. Press Check status to look at it again.");
        }
    }

    /// Another account, or another asset in the same place, has nothing to do
    /// with a purchase that goes on. It stops until the person comes back to it:
    /// the same request would be made in the name of the new account.
    pub(super) fn account_seen(&mut self, listing: &Listing) {
        if listing.account.is_none() {
            return;
        }
        let deal = listing.deal();
        for (key, buying) in &mut self.buying {
            let Some((asset, chain, account)) = &buying.of else {
                continue;
            };
            let other = *account != listing.account || *asset == listing.name.asset();
            if *key != deal && *chain == listing.name.chain && other {
                buying.paused = true;
                buying.due = None;
            }
        }
    }

    /// The open sheet of this very purchase.
    pub(super) fn sheet_of_deal(
        &mut self,
        deal: &str,
    ) -> Option<(&mut Listing, &mut Option<String>)> {
        match &mut self.sheet {
            Some(Sheet::Listing {
                listing, changed, ..
            }) if listing.deal() == deal => Some((listing, changed)),
            _ => None,
        }
    }

    /// The sheet of this purchase, also behind the form for a fee, shows the
    /// item as the person's own: no offers, and the button for its copy.
    fn sheet_is_bought(&mut self, deal: &str, keys_away: bool) {
        let sheet = match &mut self.sheet {
            Some(Sheet::Fee { back, .. }) => back.as_deref_mut(),
            sheet => sheet.as_mut(),
        };
        if let Some(Sheet::Listing {
            listing, changed, ..
        }) = sheet
        {
            if listing.deal() == deal {
                listing.access = Access::Purchased;
                listing.keys_away |= keys_away;
                *changed = None;
            }
        }
    }

    pub(super) fn sheet_listing(
        &mut self,
        asset: &str,
    ) -> Option<(&mut Listing, &mut Option<String>)> {
        match &mut self.sheet {
            Some(Sheet::Listing {
                listing, changed, ..
            }) if listing.name.asset() == asset => Some((listing, changed)),
            _ => None,
        }
    }

    pub(super) fn offer_answered(&mut self, deal: &str, asset: &str, seller: &str, bought: Bought) {
        if let Some(buying) = self.buying.get_mut(deal) {
            buying.asking = false;
        }
        if !matches!(
            bought,
            Bought::InProgress(_) | Bought::Waits(_) | Bought::Lost
        ) {
            self.recorded.remove(deal);
        }
        match &bought {
            Bought::Waits(wait) => return self.purchase_waits(deal, wait.clone()),
            // If that was the end, the same request buys anew. Only a press
            // sends it.
            Bought::Lost => {
                if let Some(buying) = self.buying.get_mut(deal) {
                    (buying.paused, buying.lost, buying.due) = (true, true, None);
                }
                return self.complain(media::LOST_OFFER);
            }
            _ => {}
        }
        self.buying.remove(deal);
        match bought {
            Bought::Waits(_) | Bought::Lost => {}
            Bought::Done(adoption) => {
                let said = match adoption {
                    Some(Adoption::Elsewhere) => "Bought. It opens on ela.city.",
                    Some(Adoption::Later) => {
                        "Bought. Use Download copy to add it to your Library here."
                    }
                    Some(Adoption::KeysAway) => {
                        self.watch.keys_away(asset);
                        "Bought, but this item’s pool cannot be reached from this Home yet. Connect the default hosting pool to open it, or add its pool in Custody."
                    }
                    _ => "Bought. The item is in your Library.",
                };
                // Its copy comes with a press, so the item stays open as theirs.
                let later = matches!(adoption, Some(Adoption::Later | Adoption::KeysAway));
                if later {
                    self.sheet_is_bought(deal, adoption == Some(Adoption::KeysAway));
                } else if self.sheet_of_deal(deal).is_some() {
                    self.close();
                }
                // The fee form can still cover the offer that just ended.
                if let (false, Some(Sheet::Fee { back, .. })) = (later, &mut self.sheet) {
                    let stale = matches!(
                        back.as_deref(),
                        Some(Sheet::Listing { listing, .. }) if listing.deal() == deal
                    );
                    if stale {
                        *back = None;
                    }
                }
                self.say(said);
                self.items_changed();
            }
            Bought::InProgress(terms) => {
                self.recorded.insert(deal.into(), terms);
                self.say(format!("{IN_PROGRESS}."));
            }
            Bought::TermsChanged(terms) => {
                self.say(match terms {
                    None => "This offer is no longer available.",
                    Some(_) => "The seller changed the terms. Review and confirm.",
                });
                if let Some((listing, changed)) = self.sheet_of_deal(deal) {
                    listing.new_terms(seller, terms.as_ref());
                    *changed = Some(seller.into());
                }
            }
            Bought::KeysAway => {
                self.watch.keys_away(asset);
                if let Some((listing, _)) = self.sheet_listing(asset) {
                    listing.keys_away = true;
                }
                self.complain(format!("Nothing was paid. {}", media::KEYS_AWAY));
            }
            Bought::Declined => self.complain(media::DECLINED),
            Bought::Refused(said) => self.complain(said),
        }
    }

    pub(super) fn held_answered(&mut self, mint: &str, bought: Bought) {
        if let Some(buying) = self.buying.get_mut(mint) {
            buying.asking = false;
        }
        match bought {
            Bought::Waits(wait) => return self.purchase_waits(mint, wait),
            // The person answered. Nothing asks again for them.
            Bought::Declined => {
                if let Some(buying) = self.buying.get_mut(mint) {
                    buying.wait = None;
                    buying.due = None;
                }
                return;
            }
            // Home's list says what is so. Until it is here nobody buys again.
            Bought::Lost => {
                if let Some(buying) = self.buying.get_mut(mint) {
                    (buying.paused, buying.lost, buying.due) = (true, true, None);
                }
                self.complain(media::LOST_ITEM);
                return self.look_mine();
            }
            _ => {}
        }
        self.buying.remove(mint);
        match bought {
            Bought::Done(_) => {
                self.say("Bought. The item is in your Library.");
                self.items_changed();
            }
            Bought::KeysAway => self.complain(format!("Nothing was paid. {}", media::KEYS_AWAY)),
            Bought::Refused(said) => {
                // The seller may ask for something else now, or have none left,
                // and this row only knows the old terms. Or the copy is not
                // here yet. The item itself says which.
                let old = [
                    media::NOT_FINISHED,
                    media::UNREACHABLE,
                    media::ALREADY_OWNED,
                ];
                let asset = self.item(mint).map(Item::asset);
                let looks = old.contains(&said.as_str()) && self.waits_for_link();
                match asset.filter(|_| looks) {
                    Some(asset) => {
                        // That look says itself when the market is away.
                        self.complain(match said == media::UNREACHABLE {
                            true => String::from(media::NOT_FINISHED),
                            false => said,
                        });
                        self.read_listing(&asset, false);
                    }
                    None => self.complain(said),
                }
            }
            _ => self.complain(media::NOT_FINISHED),
        }
    }

    /// The payment of this purchase that waits, when the person may have sent
    /// it again with a higher fee.
    pub fn fee_of(&self, deal: &str) -> Option<&String> {
        self.buying.get(deal)?.wait.as_ref()?.fee.as_ref()
    }

    pub(super) fn show_fee(&mut self, deal: &str) {
        let Some(effect) = self.fee_of(deal).cloned() else {
            return;
        };
        let back = self.sheet.take().map(Box::new);
        self.fee_said.clear();
        self.sheet = Some(Sheet::Fee {
            deal: deal.into(),
            effect,
            back,
        });
    }

    pub(super) fn send_fee(&mut self, typed: &str) {
        let Some(Sheet::Fee { deal, effect, .. }) = self.sheet.clone() else {
            return;
        };
        if self.fee_busy {
            return;
        }
        let hash = typed.trim().to_string();
        self.fee_typed.insert(effect.clone(), hash.clone());
        if self.fee_of(&deal) != Some(&effect) {
            self.fee_said = "This purchase no longer waits for that payment.".into();
            return;
        }
        if !media::is_hash(&hash) {
            self.fee_said =
                "Write the whole hash: 0x and then 64 digits or letters from a to f.".into();
            return;
        }
        self.fee_said.clear();
        self.fee_busy = true;
        let ask = json!({"effect_id": effect, "replacement_hash": hash});
        self.ask_first(Want::Fee { deal, effect }, "replace-fee", ask);
    }

    pub(super) fn fee_answered(&mut self, deal: &str, effect: &str, answer: Option<&Value>) {
        self.fee_busy = false;
        let open = matches!(&self.sheet, Some(Sheet::Fee { effect: open, .. }) if open == effect);
        if !answer.is_some_and(|answer| answer["done"].is_object()) {
            if open {
                let said = answer.map(|answer| store::text(&answer["refused"], "said", 500));
                self.fee_said = said.filter(|said| !said.is_empty()).unwrap_or_else(|| {
                    "Home could not check this payment. Look at the hash and try again.".into()
                });
            }
            return;
        }
        self.fee_typed.remove(effect);
        if open {
            self.back_from_fee();
        }
        if self.fee_of(deal).is_some_and(|waits| waits == effect) {
            self.go_on(deal);
            self.say("The new payment is the right one. Home looks at the purchase…");
        }
    }

    pub(super) fn back_from_fee(&mut self) {
        if let Some(Sheet::Fee { back, .. }) = self.sheet.take() {
            self.fee_said.clear();
            self.sheet = back.map(|sheet| *sheet);
        }
    }

    pub(super) fn connect_pool(&mut self) {
        if self.owner && !std::mem::replace(&mut self.connecting, true) {
            let asset = match &self.sheet {
                Some(Sheet::Listing { listing, .. }) => Some(listing.name.asset()),
                _ => None,
            };
            self.ask_first(Want::Connect(asset), "connect-pool", json!({}));
        }
    }

    pub(super) fn items_changed(&mut self) {
        self.look_mine();
        if self.items.here.is_some() {
            self.look_items(false, true);
        }
    }

    pub(super) fn copy(&mut self, key: &str, request: Value, press: Option<u64>, open: bool) {
        if self.copying.insert(key.into()) {
            self.say("Building your copy on this Home. This can take a few minutes.");
            let want = Want::Copy {
                key: key.into(),
                press,
                open,
            };
            self.ask_first(want, "copy", request);
        }
    }
}
