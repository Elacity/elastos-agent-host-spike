//! What the person does in Marketplace, and what Home answers.

use super::*;

impl Market {
    // -- what the person does --------------------------------------------

    pub fn happened(&mut self, press: Option<u64>, what: Happening) {
        match what {
            Happening::Pressed(id) => self.pressed(&id, press),
            Happening::RowPressed(_, key, button) => self.row_pressed(&key, &button, press),
            Happening::RowOpened(list, key) => self.row_opened(&list, &key, press),
            Happening::RowsChosen(list, keys) if list == "places" => {
                if let Some(place) = keys.first().and_then(|key| Place::named(key)) {
                    self.go(place);
                }
            }
            Happening::Typed(id, text) if id.starts_with("sale-") => self.sales.edit(&id, &text),
            Happening::FormSent(id, values) if id == "sell" => self.submit_sale(&values),
            Happening::Typed(id, text) if id == "search" => {
                self.search_text = words::cut(&text, 200);
                self.search = self.search_text.trim().to_lowercase();
                self.in_view.clear();
            }
            Happening::Typed(id, text) if id == "link" => self.link = words::cut(&text, 4_096),
            Happening::FormSent(id, values) if id == "add" => {
                if let Some(typed) = text_in(&values, "link") {
                    self.add_by_link(typed, true);
                }
            }
            Happening::FormSent(id, values) if id == "fee" => {
                if let Some(typed) = text_in(&values, "hash") {
                    self.send_fee(typed);
                }
            }
            Happening::FormSent(id, values) if id == "offer-copy" => {
                if let Some(price) = text_in(&values, "copy-price") {
                    self.draft(|draft| draft.price = words::cut(price, 40));
                }
                self.offer_copy(&values);
            }
            Happening::Typed(id, text) if id == "copy-price" => {
                self.draft(|draft| draft.price = words::cut(&text, 40));
            }
            Happening::Typed(id, text) if id == "hash" => {
                if let Some(Sheet::Fee { effect, .. }) = &self.sheet {
                    self.fee_typed
                        .insert(effect.clone(), words::cut(&text, 200));
                }
            }
            Happening::Chosen(id, keys) => {
                let key = keys.first().map(String::as_str).unwrap_or_default();
                match id.as_str() {
                    "kind" => {
                        self.group = Group::named(key);
                        self.in_view.clear();
                    }
                    "order" => {
                        let order = Order::ALL.into_iter().find(|(id, ..)| *id == key);
                        self.order = order.map_or(Order::Newest, |(.., order)| order);
                        self.in_view.clear();
                    }
                    "sale-coin" => self.sales.edit("sale-coin", key),
                    "copy-kind" => self.draft(|draft| draft.kind = key.into()),
                    "copy-to" => self.draft(|draft| draft.to = key.into()),
                    "copy-minutes" => {
                        let known = copies::LOANS
                            .iter()
                            .find(|(minutes, _)| minutes.to_string() == key);
                        if let Some((minutes, _)) = known {
                            self.draft(|draft| draft.minutes = *minutes);
                        }
                    }
                    _ => {}
                }
            }
            Happening::PageShown(_, page) => {
                let tab = Tab::ALL
                    .into_iter()
                    .find(|tab| page == format!("tab-{}", tab.id()));
                if let Some(tab) = tab {
                    self.show_tab(tab);
                }
            }
            Happening::Confirmed(_) => self.confirmed(press),
            Happening::Left(id) => match id.as_str() {
                "sheet" if matches!(self.sheet, Some(Sheet::Fee { .. })) => self.back_from_fee(),
                "sheet" => self.close(),
                "split" => self.in_main = false,
                "getting" => self.pressed("stop", press),
                _ => {}
            },
            Happening::RowsWanted(list, version, first, count) => {
                let known = self.lists.iter().find(|(id, _)| **id == list);
                if let Some((id, _)) = known.filter(|(_, list)| list.version == version) {
                    self.in_view.insert(id, (first, count));
                }
            }
            Happening::WindowShown(_) => {
                if self.hidden && self.right == Right::Yes {
                    if let Some(Sheet::Offer(id)) = self.sheet.clone() {
                        self.look_at_pass_again(&id);
                    }
                }
                self.hidden = false;
                self.watch.hide(false, self.now);
                if self.right == Right::Yes && !self.models.is_first() {
                    self.look_models();
                    self.look_access();
                }
                self.look_here();
            }
            Happening::WindowHidden => {
                self.hidden = true;
                self.watch.hide(true, self.now);
            }
            Happening::ServiceChanged(service) if service == "catalog" => {
                self.outside_changed();
            }
            _ => {}
        }
        self.sort_out();
        self.watch_rows();
    }

    pub(super) fn pressed(&mut self, id: &str, press: Option<u64>) {
        if let Some(place) = id.strip_prefix("all-") {
            match (self.place, Group::named(place)) {
                (Place::Media, Some(group)) => {
                    self.group = Some(group);
                    self.in_view.clear();
                }
                _ => self.go(Place::named(place).unwrap_or_default()),
            }
            return;
        }
        if let Some(seller) = id.strip_prefix("buy-") {
            return self.buy_offer(seller);
        }
        if let (Some(button), Some(Sheet::Offer(open))) = (id.strip_prefix("pass-"), &self.sheet) {
            let open = open.clone();
            return self.buy_pass(&open, button);
        }
        match id {
            "ask-again" => {
                self.right = Right::Asking;
                self.asks.push_front(Ask::Right);
            }
            "refresh" => {
                self.status = None;
                self.model_said = None;
                self.counting = self.place == Place::Media;
                self.refresh_requested = self.place == Place::Discover;
                self.refresh();
            }
            "paid-apps" if self.owner => {
                self.sheet = Some(Sheet::Paid);
                self.open_sales();
                self.look_access();
            }
            "paid-on" | "paid-off" if self.owner => self.switch_paid(id == "paid-on"),
            "copies-again" => self.look_copies(),
            "connect-pool" => self.connect_pool(),
            "allow" | "paid-access-ask"
                if self.needed.as_ref().is_some_and(|needed| needed.can_allow) =>
            {
                if !std::mem::replace(&mut self.allowing, true) {
                    self.ask_first(Want::Allow, "allow-access", json!({}));
                }
            }
            "market-again" => self.look_items(false, false),
            "channels-again" => self.look_channels(),
            "inbox" => self.open_app(press, "inbox", json!({})),
            "whole-shelf" => {
                self.group = None;
                self.in_view.clear();
            }
            "creator" => self.open_creator(press),
            "wallet" => self.open_app(press, "wallet", json!({})),
            _ => self.sheet_pressed(id, press),
        }
    }

    pub fn creator(&self) -> Option<&App> {
        self.app("creator").filter(|app| app.opens.is_some())
    }

    pub(super) fn open_creator(&mut self, press: Option<u64>) {
        if self.creator().is_some() {
            self.open_installed("creator", press);
        }
    }

    /// A button inside the open sheet.
    pub(super) fn sheet_pressed(&mut self, id: &str, press: Option<u64>) {
        let Some(sheet) = self.sheet.clone() else {
            return;
        };
        match (sheet, id) {
            (Sheet::Paid, _) => self.sale_button(id),
            (Sheet::App(app), "update-inbox") => {
                if let Some((_, card)) = self
                    .app(&app)
                    .and_then(|app| app.available_version.as_ref())
                {
                    self.open_app(press, "inbox", json!({"notification_id": card}));
                }
            }
            (Sheet::App(app), "remove") => self.remove(&app),
            (Sheet::App(app), "ask-publisher") => self.ask_publisher(&app),
            (Sheet::Offer(offer), "look-at-pass") => self.look_at_pass(&offer),
            (Sheet::Service(id), "remove-service") => self.remove_service(&id, false),
            (Sheet::Service(id), "remove-service-files") => self.remove_service(&id, true),
            (Sheet::Webspace(id), "end-stay") => self.end_stay(&id),
            (Sheet::Copy(copy), "withdraw") => {
                self.copy_step(copy.withdraw(), "The copy is no longer on offer.");
            }
            (
                Sheet::Listing {
                    listing, details, ..
                },
                "check-access",
            ) => {
                self.read_listing(&listing.name.asset(), details);
            }
            (Sheet::Listing { listing, .. }, "fee") => self.show_fee(&listing.deal()),
            (Sheet::Model(model), "stop") => {
                self.model_busy = true;
                self.model_presses += 1;
                let want = Want::StopModel(model.clone());
                self.ask_first(want, "stop-model", json!({"id": model}));
            }
            (Sheet::Model(model), "look") => {
                self.model_said = None;
                self.model_fails = (0, 0);
                self.look_at_model(model);
            }
            (Sheet::Listing { listing, .. }, "download") => {
                self.copy(&listing.name.asset(), listing.name.copy(), press, false);
            }
            _ => {}
        }
    }

    /// The one main button of the open sheet.
    pub(super) fn confirmed(&mut self, press: Option<u64>) {
        let Some(sheet) = self.sheet.clone() else {
            return;
        };
        match sheet {
            Sheet::App(id) => self.open_installed(&id, press),
            Sheet::Offer(id) => self.install(&id),
            Sheet::Shared(id) => self.use_shared(&id, press),
            Sheet::Buy { mint, .. } => self.buy_held(&mint),
            Sheet::Service(_) | Sheet::Webspace(_) | Sheet::Copy(_) | Sheet::Fee { .. } => {}
            Sheet::Listing { listing, .. } => {
                self.copy(&listing.name.asset(), listing.name.copy(), press, false);
            }
            Sheet::Paid | Sheet::Share(_) => {}
            Sheet::Model(id) => {
                let Some(model) = self.model(&id) else { return };
                if model.runtime.ready {
                    self.use_model(&id, press);
                } else if !model.runtime.at_work() && model.fits == "fits" && !self.model_busy {
                    self.model_busy = true;
                    self.model_presses += 1;
                    self.model_said = None;
                    self.ask_first(Want::GetModel(id.clone()), "get-model", json!({"id": id}));
                }
            }
        }
    }

    pub(super) fn use_shared(&mut self, key: &str, press: Option<u64>) {
        if let Some(id) = self.shared_model(key).map(|shared| shared.id.clone()) {
            self.close();
            self.open_app(press, "assistant", json!({"offer_id": id}));
        }
    }

    pub(super) fn row_opened(&mut self, list: &str, key: &str, press: Option<u64>) {
        let sheet = match list {
            "places" => {
                if let Some(place) = Place::named(key) {
                    self.go(place);
                }
                return;
            }
            "published" => return self.show_offer(key),
            "services" => self.service(key).map(|_| Sheet::Service(key.into())),
            "webspaces" => self.webspace(key).map(|_| Sheet::Webspace(key.into())),
            "shared" => self.shared_model(key).map(|_| Sheet::Shared(key.into())),
            "models" => {
                if self.model(key).is_some() {
                    self.show_model(key.into());
                }
                return;
            }
            "channels" => return,
            _ if self.place == Place::Copies => {
                let own = self.copy_at(key).cloned();
                return own.map_or((), |copy| self.show_copy(copy));
            }
            list if self.place == Place::Media
                && (Group::named(list).is_some() || list == "local") =>
            {
                return self.open_card(key, press);
            }
            _ => self.app(key).map(|_| Sheet::App(key.into())),
        };
        if sheet.is_some() {
            self.close();
            self.sheet = sheet;
        }
    }

    /// Opening the card of an item does what its first button does.
    pub(super) fn open_card(&mut self, key: &str, press: Option<u64>) {
        let Some(item) = self.item(key) else { return };
        let first = crate::view::card(self, item)
            .buttons
            .first()
            .map(|button| button.id.clone());
        match first {
            Some(button) => self.row_pressed(key, &button, press),
            None => {
                let asset = item.asset();
                self.read_listing(&asset, true);
            }
        }
    }

    pub(super) fn row_pressed(&mut self, key: &str, button: &str, press: Option<u64>) {
        if self.offer(key).is_some() && button == "install" {
            return self.install(key);
        }
        if self.offer(key).is_some() && button == "view" {
            return self.show_offer(key);
        }
        if self.place == Place::Copies {
            return self.copy_pressed(key, button);
        }
        if button == "open" && self.shared_model(key).is_some() {
            return self.use_shared(key, press);
        }
        if button == "open" && self.app(key).is_some() {
            return self.open_installed(key, press);
        }
        let Some(item) = self.item(key).cloned() else {
            return;
        };
        let asset = item.asset();
        match (button, &item.mint) {
            ("open", Some(mint)) if item.access != Access::Available => {
                self.open_item(mint, item.viewer, press);
            }
            // Only the chain says that it is theirs: Home builds the copy first
            // and opens it then.
            ("open", _) => match self
                .watch
                .listing(&asset)
                .map(|listing| listing.name.copy())
            {
                Some(request) => self.copy(&asset, request, press, true),
                None => {
                    if self.reading.insert(asset.clone()) {
                        let start =
                            json!({"item": {"ledger": item.ledger, "token_id": item.token}});
                        let want = Want::Look { asset, press };
                        self.ask_first(want, "item", json!({"start": start}));
                    }
                }
            },
            ("download", Some(mint)) => self.copy(mint, json!({"mint_id": mint}), press, false),
            ("download", None) => match self
                .watch
                .listing(&asset)
                .map(|listing| listing.name.copy())
            {
                Some(request) => self.copy(&asset, request, press, false),
                // Its sheet has the same button, or says why there is none.
                None => self.read_listing(&asset, false),
            },
            ("buy", Some(mint)) if item.access == Access::Available && item.priced() => {
                let terms = item.terms();
                self.close();
                self.sheet = Some(Sheet::Buy {
                    mint: mint.clone(),
                    terms,
                });
            }
            ("share", Some(mint)) => {
                self.close();
                self.sheet = Some(Sheet::Share(mint.clone()));
            }
            ("continue" | "check", Some(mint)) => self.buy_held(mint),
            ("fee", Some(mint)) => self.show_fee(mint),
            ("connect", _) => self.connect_pool(),
            ("buy", None) | ("offers", _) => self.read_listing(&asset, false),
            ("details", _) => self.read_listing(&asset, true),
            ("view", _) => {
                if let Some(listing) = self.watch.listing(&asset).cloned() {
                    self.show_listing(listing, false);
                }
            }
            ("wallet", _) => self.open_app(press, "wallet", json!({})),
            ("again", _) => self.watch.forget(Some(&asset)),
            _ => {}
        }
    }

    // -- what Home answers -----------------------------------------------

    pub fn answered(&mut self, want: Want, result: Result<Value, Refused>) {
        let said = |result: &Result<Value, Refused>| {
            result
                .as_ref()
                .err()
                .map(|refused| match refused.said.is_empty() {
                    true => NOT_FROM_HOME.to_string(),
                    false => refused.said.clone(),
                })
        };
        let problem = said(&result);
        // A right that is gone ends every other question as well.
        let taken = matches!(&result, Err(refused) if refused.why == Why::Denied)
            && matches!(want, Want::Installed | Want::Offers);
        if taken {
            self.right = Right::No;
        }
        // Home did not say what became of the question. Every other refusal means
        // that nothing was done.
        let lost = matches!(&result, Err(refused)
            if matches!(refused.why, Why::Unavailable | Why::Timeout | Why::Internal));
        let answer = result.as_ref().ok();
        let standing = answer.and_then(|answer| answer["lists"].as_str());
        let standing = standing.map(str::to_owned);
        match want {
            Want::Installed if self.apps.is_old() && !taken => {
                self.ask(Want::Installed, "installed", json!({}));
            }
            Want::Mine if self.mine.is_old() => self.ask(Want::Mine, "mine", json!({})),
            Want::Items { again } if self.items.is_old() => {
                if self.items.is_first()
                    && (self.hidden || self.place != Place::Media || self.tab == Tab::Shops)
                {
                    self.items.loading = false;
                } else {
                    self.ask(Want::Items { again }, "items", json!({"kept": false}));
                }
            }
            Want::Channels if self.channels.is_old() => {
                self.channels.loading = false;
                if !self.hidden && self.place == Place::Media && self.tab == Tab::Shops {
                    self.look_channels();
                }
            }
            Want::Offers if self.looking.is_old() && !taken => {
                self.ask(Want::Offers, "offers", json!({}));
            }
            Want::Installed => {
                let read = result.map(|answer| {
                    let (apps, unread) = store::rows(&answer, "apps", App::read);
                    self.unread = unread;
                    self.owner = answer["owner"] == true;
                    self.protected = answer["protected_items"] == true;
                    self.numbered = answer["numbered_copies"] == true;
                    apps
                });
                // After a look that failed, the next answer about the offers
                // brings another one.
                self.standing = standing.unwrap_or_default();
                self.apps.end(read.map_err(|_| problem.unwrap_or_default()));
                let off = self.place == Place::Media && !self.protected;
                if off || self.place == Place::Copies && !self.numbered {
                    self.go(Place::Discover);
                }
                self.follow_wanted_link();
                self.look_here();
            }
            Want::Offers => {
                self.offers_due = self.now + LOOK_FOR_APPS;
                if let Some(answer) = answer {
                    self.refresh_requested = false;
                    self.looking.end(Ok(answer["looking"] == true));
                    let offers = store::rows(answer, "items", Offer::read).0;
                    let before = std::mem::replace(&mut self.offers, offers);
                    // A pass can end or an app can be removed again while
                    // its offer stays open. Keep an unchanged price usable.
                    if let Some(Sheet::Offer(id)) = &self.sheet {
                        let sold = before.iter().any(|old| old.id == *id && old.sells());
                        let held = matches!(self.passes.get(id), Some(Pass::Held));
                        if !self.hidden
                            && (held || !sold)
                            && self.offer(id).is_some_and(Offer::sells)
                        {
                            let id = id.clone();
                            self.look_at_pass(&id);
                        }
                    }
                    self.services = store::rows(answer, "services", Service::read).0;
                    self.webspaces = store::rows(answer, "webspaces", Webspace::read).0;
                } else {
                    self.looking.end(Err(problem.unwrap_or_default()));
                    // What Home found before stays. It did not say now if the
                    // installed apps changed, so they are asked for.
                    if !taken {
                        self.look_installed();
                    }
                }
                // An app came, went or changed somewhere else in Home.
                if standing.is_some_and(|standing| standing != self.standing) {
                    self.look_installed();
                }
            }
            Want::Models if self.models.is_old() => self.ask_models(),
            Want::Models => {
                let known = std::mem::take(&mut self.model_heard);
                let known = known.iter().filter(|(_, turn)| **turn > self.models_asked);
                let known: Vec<_> = known.filter_map(|(id, _)| self.model(id)).collect();
                let known = known
                    .iter()
                    .map(|model| (model.id.clone(), model.runtime.clone()));
                let known: BTreeMap<_, _> = known.collect();
                if let Some(state) = answer.and_then(|answer| answer["state"].as_str()) {
                    self.models_state = state.into();
                }
                let read = result.map(|answer| store::rows(&answer, "models", Model::read).0);
                self.models
                    .end(read.map_err(|_| problem.unwrap_or_default()));
                for model in self.models.here.iter_mut().flatten() {
                    if let Some(runtime) = known.get(&model.id) {
                        model.runtime = runtime.clone();
                    }
                }
                self.show_wanted_model();
                self.watch_model();
            }
            // The person pressed something since: this answer is from before it.
            Want::Model { presses, .. } if presses != self.model_presses => self.watch_model(),
            Want::Model { id, turn, .. } => self.model_answered(&id, result, Some(turn)),
            Want::GetModel(id) | Want::StopModel(id) => self.model_answered(&id, result, None),
            Want::OpenModel { id, press } => {
                let kept = result.is_ok();
                self.model_answered(&id, result, None);
                if kept && self.model(&id).is_some_and(|model| model.runtime.ready) {
                    self.start_assistant(&id, press);
                }
            }
            Want::Shared => {
                self.unreachable = answer.map_or(0, |answer| {
                    answer["unreachable"].as_u64().unwrap_or_default()
                });
                let read = result.map(|answer| store::rows(&answer, "models", Shared::read).0);
                self.shared
                    .end(read.map_err(|_| problem.unwrap_or_default()));
            }
            Want::Access(turn) => {
                if let Some(answer) = answer.filter(|_| turn == self.access_turn) {
                    self.needed = needed(answer);
                    let wait = self.needed.as_ref().is_some_and(|needed| needed.items);
                    // The owner allowed it or took it back while nobody had this
                    // window open. What stands here is from before that.
                    let before = self.items_waited.replace(wait);
                    if before.is_some_and(|before| before != wait) {
                        self.outside_changed();
                        self.items_waited = Some(wait);
                    }
                }
            }
            Want::Allow => {
                self.allowing = false;
                match problem {
                    Some(problem) => self.did_not_happen(&problem, "Nothing was allowed."),
                    None => {
                        self.needed = None;
                        self.items_waited = None;
                        match self.sheet.clone() {
                            Some(Sheet::Paid) => self.load_sales(),
                            Some(Sheet::Offer(id)) => self.look_at_pass(&id),
                            _ => {}
                        }
                        self.look_access();
                        self.look_offers();
                        if self.protected {
                            self.refresh_media();
                        }
                    }
                }
            }
            Want::Prices => {
                if let Some(answer) = answer {
                    self.coins = coins(answer);
                }
            }
            Want::Mine => {
                let read = result.map(|answer| {
                    let (items, unread) = store::rows(&answer, "listings", Item::held);
                    self.bought = store::rows(&answer, "bought", Item::bought).0;
                    // This list says what became of a purchase whose answer was
                    // lost.
                    self.buying
                        .retain(|_, buying| !(buying.lost && buying.of.is_none()));
                    for item in &items {
                        if item.access != Access::Available {
                            if let Some(mint) = &item.mint {
                                self.buying.remove(mint);
                            }
                        }
                    }
                    self.mine_cut = answer["truncated"] == true;
                    self.mine_unread = unread;
                    items
                });
                self.mine.end(read.map_err(|_| problem.unwrap_or_default()));
                self.terms_of_sheet();
                self.ask_about_free_items();
            }
            Want::Items { again } => self.items_answered(again, result, problem),
            Want::Channels => {
                self.channels_state = answer.map_or(Outside::Unreachable, Outside::read);
                let read = result.map(|answer| store::rows(&answer, "channels", Channel::read).0);
                self.channels
                    .end(read.map_err(|_| problem.unwrap_or_default()));
                self.look_access();
                let ids: Vec<_> = self
                    .channels
                    .here
                    .iter()
                    .flatten()
                    .map(|channel| channel.id.clone())
                    .collect();
                self.ask_about_channels(&ids);
            }
            Want::ChannelAccess(ids) => {
                // A channel that Home could not check is not checked for ever.
                for id in ids {
                    self.channel_access.insert(id, "unknown".into());
                }
                let rows = answer.and_then(|answer| answer["channels"].as_array());
                for row in rows.into_iter().flatten() {
                    if let (Some(id), Some(state)) = (row["id"].as_str(), row["state"].as_str()) {
                        self.channel_access.insert(id.into(), state.into());
                    }
                }
            }
            Want::Facts(_) => {
                self.facts_loading = false;
                let rows = answer.and_then(|answer| answer["facts"].as_array());
                for row in rows.into_iter().flatten() {
                    if let Some(id) = row["id"].as_str() {
                        let picture = row["picture"].as_str().map(str::to_owned);
                        self.facts
                            .insert(id.into(), (store::text(row, "name", 500), picture));
                    }
                }
            }
            Want::Watch(asset) => {
                self.note_day(answer);
                let said = answer.map_or(Said::Failed, Said::read);
                if let Said::Listing(listing) = &said {
                    self.account_seen(listing);
                }
                self.watch.answered(&asset, said, self.now);
            }
            Want::Offers1 { asset, details } => {
                self.reading.remove(&asset);
                if let Some(listing) = self.listing_answered(&asset, answer) {
                    // The person has another sheet open by now: it stays.
                    let same = matches!(&self.sheet, Some(Sheet::Listing { listing: open, .. })
                        if open.name.asset() == asset);
                    if same || self.sheet.is_none() {
                        self.show_listing(listing, details);
                    }
                }
            }
            Want::Look { asset, press } => {
                self.reading.remove(&asset);
                if let Some(listing) = self.listing_answered(&asset, answer) {
                    // The press goes on, as if the answer had been here before
                    // it. An item that opens elsewhere says so on its card.
                    if listing.opens != Opens::Elsewhere {
                        self.copy(&asset, listing.name.copy(), press, true);
                    }
                }
            }
            Want::Link { start, typed, own } => {
                self.adding = false;
                self.note_day(answer);
                let link = start["token_uri"].as_str();
                if let (true, Some(link)) = (
                    answer.is_some_and(|answer| answer["code"] == "legacy_listing"),
                    link,
                ) {
                    self.adding = true;
                    // The older kind of link has one spelling.
                    let link = link.replacen("ipfs://", "elastos://", 1);
                    let want = Want::AddItem { typed, own };
                    self.ask_first(want, "add-item", json!({"link": link}));
                } else {
                    let asset = start["item"].as_object().map(|item| {
                        let field = |name: &str| item[name].as_str().unwrap_or_default();
                        media::asset(field("ledger"), field("token_id"))
                    });
                    match self.listing_answered(&asset.unwrap_or_default(), answer) {
                        Some(listing) if self.waits_for_link() => {
                            self.link_done(&typed, own);
                            self.show_listing(listing, false);
                        }
                        Some(_) => {
                            self.link_failed(
                                &typed,
                                own,
                                "The listing is ready. Press Add listing to see it.",
                            );
                        }
                        None if own => {}
                        None if self.link.is_empty() => self.link = typed,
                        None => {}
                    }
                    self.follow_wanted_link();
                }
            }
            Want::AddItem { typed, own } => {
                self.adding = false;
                if answer.is_some_and(|answer| !answer["done"].is_null()) {
                    self.link_done(&typed, own);
                    self.say("Listing added.");
                } else {
                    if !own && self.link.is_empty() {
                        self.link = typed;
                    }
                    self.complain(match lost {
                        true => media::LOST_LINK,
                        false => "That listing could not be added.",
                    });
                }
                self.look_mine();
                self.follow_wanted_link();
            }
            Want::Connect(asset) => {
                self.connecting = false;
                match (&problem, answer) {
                    (Some(problem), _) => self.did_not_happen(problem, "No pool was connected."),
                    (None, answer) => {
                        let said = answer.map(|answer| store::text(answer, "said", 500));
                        self.say(said.unwrap_or_default());
                        self.watch.forget(None);
                        if let Some(asset) = asset {
                            if self.sheet_listing(&asset).is_some() {
                                self.read_listing(&asset, false);
                            }
                        }
                        self.items_changed();
                    }
                }
            }
            Want::Sales(_) | Want::Switch(_) | Want::Sell | Want::PassChannels => {
                self.sale_answer(want, answer.unwrap_or(&Value::Null), problem);
            }
            Want::Pass(id, look) => {
                self.pass_seen(id, look, Pass::read(answer.unwrap_or(&Value::Null)));
            }
            Want::BuyPass(id) => {
                // A refusal of Home itself comes before anything was done. What
                // it recorded before is still there.
                let press = self.presses.get(&id);
                let started = press.is_some_and(|(_, press)| press.recorded);
                let refused = problem.filter(|_| !lost).map(|said| {
                    json!({"state": "refused", "code": "app_refused", "started": started, "said": said})
                });
                let said = pass::Said::read(answer.or(refused.as_ref()));
                self.pass_answered(&id, said);
            }
            Want::Fee { deal, effect } => self.fee_answered(&deal, &effect, answer),
            Want::AskPublisher(_) => {
                self.asking_publisher = None;
                match (&problem, answer) {
                    (Some(problem), _) => self.complain(problem.clone()),
                    (None, Some(answer)) if answer["approved"] == true => {
                        self.say("You approved this publisher. The app opens again.");
                    }
                    _ => self.say(
                        "The publisher was not approved. The app stays, and it does not open.",
                    ),
                }
                self.look_installed();
                self.look_offers();
            }
            Want::RemoveService => {
                self.removing_service = false;
                match (&problem, answer) {
                    (Some(problem), _) => self.did_not_happen(problem, "The service stays."),
                    (None, answer) => {
                        let said = answer.map(|answer| store::text(answer, "said", 900));
                        self.say(said.unwrap_or_default());
                    }
                }
                self.look_installed();
                self.look_offers();
            }
            Want::EndStay => {
                self.ending_stay = false;
                match (&problem, answer) {
                    (Some(problem), _) => self.did_not_happen(problem, "The WebSpace stays."),
                    (None, answer) => {
                        let said = answer.map(|answer| store::text(answer, "said", 900));
                        self.say(said.unwrap_or_default());
                    }
                }
                self.look_offers();
            }
            // A step that began meanwhile brings the newer answer.
            Want::Copies => {
                self.copies.loading = false;
                self.copies_due = self.now + copies::LOOK_AGAIN;
                if !self.copy_busy {
                    match answer.and_then(Copies::read) {
                        Some(now) => self.copies_are(now),
                        None => {
                            let problem = problem.unwrap_or_else(|| NOT_FROM_HOME.into());
                            self.copies.problem = Some(problem);
                        }
                    }
                }
            }
            Want::CopyStep(done) => {
                self.copy_busy = false;
                match answer.and_then(Copies::read) {
                    Some(now) => {
                        self.copies_are(now);
                        self.say(done);
                    }
                    None if lost => {
                        self.complain("Home’s answer did not arrive. Your copies show what is so.");
                        self.look_copies();
                    }
                    None => {
                        self.complain(problem.unwrap_or_else(|| NOT_FROM_HOME.into()));
                        self.look_copies();
                    }
                }
            }
            Want::Install { id, update } => {
                self.installing = None;
                if let Some(problem) = problem {
                    self.did_not_happen(&problem, "Nothing was installed.");
                } else if let Some(answer) = answer {
                    // A second press can come before the next list arrives.
                    let waiting = answer["waiting"] == true;
                    if let Some(offer) = self.offers.iter_mut().find(|offer| offer.id == id) {
                        if waiting {
                            offer.state = store::OfferState::Waiting;
                        } else if answer["done"] == true {
                            offer.state = store::OfferState::Here;
                        }
                    }
                    if waiting {
                        self.say("Review the service in Inbox.");
                    } else {
                        self.say(store::text(answer, "said", 500));
                    }
                }
                if let (Some(update), Some(status)) = (update, &mut self.status) {
                    status.text = format!("{update}. {}", status.text);
                }
                self.look_installed();
                self.look_offers();
            }
            Want::Remove(id) => {
                self.removing = None;
                match (&problem, answer) {
                    (Some(problem), _) => self.did_not_happen(problem, "The app stays."),
                    (None, answer) => {
                        if let Some(apps) = &mut self.apps.here {
                            apps.retain(|app| app.id != id);
                        }
                        let said = answer.map(|answer| store::text(answer, "said", 500));
                        self.say(said.unwrap_or_default());
                    }
                }
                self.look_installed();
                self.look_offers();
            }
            Want::BuyHeld(mint) => {
                let bought = bought(answer, problem, lost, true);
                self.held_answered(&mint, bought);
            }
            Want::BuyOffer {
                deal,
                asset,
                seller,
            } => {
                let bought = bought(answer, problem, lost, false);
                self.offer_answered(&deal, &asset, &seller, bought);
            }
            Want::Copy { key, press, open } => {
                let gone = json!({"refused": {"code": "answer_lost"}});
                self.copied(&key, press, open, answer.or(lost.then_some(&gone)));
            }
        }
        self.count_media();
        self.sort_out();
        self.watch_rows();
    }

    pub(super) fn link_done(&mut self, typed: &str, own: bool) {
        if own && self.link.trim() == typed {
            self.link.clear();
        }
    }

    pub(super) fn ask_about_channels(&mut self, ids: &[String]) {
        for ids in ids.chunks(CHANNELS_AT_ONCE) {
            let want = Want::ChannelAccess(ids.into());
            self.ask(want, "channel-access", json!({"ids": ids}));
        }
    }

    /// An item that comes with a channel opens for whoever has that channel.
    pub(super) fn ask_about_free_items(&mut self) {
        let items = self.mine.here.iter().chain(&self.items.here).flatten();
        let ids: BTreeSet<_> = items
            .filter(|item| item.of_channel() && !self.channel_access.contains_key(&item.ledger))
            .map(|item| item.ledger.clone())
            .collect();
        let ids: Vec<_> = ids.into_iter().collect();
        for id in &ids {
            self.channel_access.insert(id.clone(), "asked".into());
        }
        self.ask_about_channels(&ids);
    }

    /// What a refresh of Media found, for the person who asked for it. Only a
    /// list that was read has a count.
    pub(super) fn count_media(&mut self) {
        let shops = self.tab == Tab::Shops;
        let explore = self.tab == Tab::Explore;
        let waits = match shops {
            true => self.channels.loading,
            false => self.mine.loading || explore && self.items.loading,
        };
        if !self.counting || waits {
            return;
        }
        self.counting = false;
        let open = |state: Outside| state == Outside::Open;
        let known = match shops {
            true => self.channels.problem.is_none() && open(self.channels_state),
            false => {
                let market = self.items.problem.is_none() && open(self.items_state);
                self.mine.problem.is_none() && (market || !explore)
            }
        };
        // Whatever could not be read says so itself.
        if self.status.is_some() || !known {
            return;
        }
        let all = |count: usize, one: &str, many: &str| words::count(count as u64, one, many);
        if shops {
            let channels = self.channels.here.as_ref().map_or(0, Vec::len);
            return self.say(format!("{}.", all(channels, "channel", "channels")));
        }
        let held = self.mine.here.iter().flatten();
        let mine = held.filter(|item| item.access == Access::Creator).count();
        let items = all(self.shelf_items().len(), "item", "items");
        self.say(format!("{items} · {mine} yours."));
    }

    /// The press came to nothing: the other app did not open.
    pub fn not_opened(&mut self, refused: &Refused) {
        self.complain(match refused.why {
            // Home takes a press for ten seconds.
            Why::Denied => "That took a while. Press again to open it.".to_string(),
            _ if refused.said.is_empty() => NOT_FROM_HOME.into(),
            _ => refused.said.clone(),
        });
    }

    pub(super) fn note_day(&mut self, answer: Option<&Value>) {
        if let Some(at) = answer.and_then(|answer| answer["at"].as_u64()) {
            self.watch.set_day(at, self.now);
        }
    }

    pub(super) fn items_answered(
        &mut self,
        again: bool,
        result: Result<Value, Refused>,
        problem: Option<String>,
    ) {
        self.note_day(result.as_ref().ok());
        // How long a new item usually waits for the chain. Without it no item is
        // taken for one that waits.
        let wait = result
            .as_ref()
            .ok()
            .and_then(|answer| answer["wait"].as_u64());
        let wait = wait.unwrap_or_default();
        let state = result.as_ref().map_or(Outside::Unreachable, Outside::read);
        let failed = state == Outside::Unreachable;
        self.look_access();
        let waiting = self.needed.as_ref().is_some_and(|needed| needed.items);
        if failed && again && !waiting && !std::mem::replace(&mut self.items_tried_again, true) {
            // Explore says that it loads until the second answer is here.
            self.items.loading = false;
            self.items_again = Some(self.now + MARKET_AGAIN);
            return;
        }
        self.items_state = state;
        let age = result
            .as_ref()
            .ok()
            .and_then(|answer| answer["age"].as_u64());
        self.items_at = self.now;
        self.items_age = age.unwrap_or_default().saturating_mul(1000);
        let read = match (failed, result) {
            (false, Ok(answer)) => Ok(store::rows(&answer, "items", Item::listed).0),
            // A market that nobody reached is not an empty one.
            _ => Err(problem.unwrap_or_else(|| media::UNREACHABLE.into())),
        };
        self.items.end(read);
        self.terms_of_sheet();
        self.ask_about_free_items();
        let new = self.items.here.iter().flatten();
        let new = new.filter(|item| {
            item.mint.is_none() && item.access == Access::Available && !item.of_channel()
        });
        for (asset, published_at) in new
            .map(|item| (item.asset(), item.published_at))
            .collect::<Vec<_>>()
        {
            self.watch.guess(&asset, published_at, wait, self.now);
        }
    }

    /// The listing in an answer, noted for its row, or the words why there is
    /// none.
    pub(super) fn listing_answered(
        &mut self,
        asset: &str,
        answer: Option<&Value>,
    ) -> Option<Listing> {
        self.note_day(answer);
        let said = answer.map_or(Said::Failed, Said::read);
        match said {
            Said::Listing(listing) => {
                self.account_seen(&listing);
                let asset = listing.name.asset();
                self.watch
                    .note(&asset, (*listing).clone(), self.now, self.now);
                Some(*listing)
            }
            Said::Pending(ready_at) => {
                if !asset.is_empty() {
                    self.watch.mark_pending(asset, ready_at, self.now);
                }
                let day = self.watch.seconds(self.now).unwrap_or(ready_at);
                let left = ready_at.saturating_sub(day).div_ceil(60);
                self.say(match left {
                    0 => "Confirming on Base · ready any moment now".to_string(),
                    left => format!("Confirming on Base · ready in about {left} min"),
                });
                None
            }
            _ => {
                let code = answer.and_then(|answer| answer["code"].as_str());
                self.complain(media::no_listing(code.unwrap_or("unavailable")));
                None
            }
        }
    }

    pub(super) fn copied(
        &mut self,
        key: &str,
        press: Option<u64>,
        open: bool,
        answer: Option<&Value>,
    ) {
        self.copying.remove(key);
        let none = Value::Null;
        let answer = answer.unwrap_or(&none);
        let done = &answer["done"];
        if done.is_null() {
            if answer["refused"]["code"] == "custody_elsewhere" {
                self.watch.keys_away(key);
                if let Some((listing, _)) = self.sheet_listing(key) {
                    listing.keys_away = true;
                }
            }
            self.complain(media::copy_refused(answer));
            return;
        }
        if self.sheet_listing(key).is_some() {
            self.close();
        }
        match done["mint_id"]
            .as_str()
            .filter(|mint| open && media::is_mint(mint))
        {
            Some(mint) => {
                self.status = None;
                self.open_item(mint, Viewer::read(&done["content_kind"]), press);
            }
            None => self.say("Saved to your Library"),
        }
        self.items_changed();
    }
}

/// The id of a shared model can be longer than the key of a row may be.
pub fn shared_key(shared: &Shared) -> String {
    match shared.id.len() {
        0..=128 => shared.id.clone(),
        _ => words::cut(&shared.id, 128),
    }
}

pub(super) fn bought(
    answer: Option<&Value>,
    problem: Option<String>,
    lost: bool,
    held: bool,
) -> Bought {
    match answer {
        Some(answer) => Bought::read(answer, held),
        None if lost => Bought::Lost,
        None => Bought::Refused(problem.unwrap_or_else(|| media::NOT_FINISHED.into())),
    }
}

pub(super) fn coins(answer: &Value) -> Vec<Coin> {
    let rows = answer["coins"].as_array().into_iter().flatten();
    let coin = |row: &Value| {
        let address = row["address"].as_str()?.to_ascii_lowercase();
        let places = row["decimals"].as_u64().filter(|places| *places <= 36)?;
        media::is_address(&address).then(|| Coin {
            address,
            symbol: store::text(row, "symbol", 12),
            places: places as usize,
        })
    };
    rows.filter_map(coin).collect()
}

pub(super) fn names(hosts: &[&str]) -> String {
    match hosts {
        [] => String::new(),
        [one] => (*one).into(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What to ask the owner for, or none when Home allows everything.
pub(super) fn needed(answer: &Value) -> Option<Needed> {
    let needs = answer["needs"].as_array()?;
    let hosts = |purpose: &str| {
        let mut hosts: Vec<&str> = Vec::new();
        for need in needs.iter().filter(|need| need["purpose"] == purpose) {
            if let Some(host) = need["host"].as_str().filter(|host| !hosts.contains(host)) {
                hosts.push(host);
            }
        }
        hosts
    };
    let (items, purchases, apps) = (hosts("items"), hosts("purchases"), hosts("apps"));
    let mut wants = Vec::new();
    if !items.is_empty() {
        wants.push(format!("show other people's items from {}", names(&items)));
    }
    if !purchases.is_empty() {
        wants.push(format!(
            "check prices and purchases at {}",
            names(&purchases)
        ));
    }
    if !apps.is_empty() {
        wants.push(format!("get apps from {}", names(&apps)));
    }
    let can_allow = answer["can_allow"] == true;
    // Titles and covers come from Homes that hold them, not from these
    // addresses.
    let seen = match items.is_empty() {
        true => "",
        false => " Homes that offer these items, and the ElastOS publisher's server, can see which ones you look at.",
    };
    let text = match can_allow {
        true => format!("Marketplace needs your permission to {}.{seen}", wants.join(", and to ")),
        false => "Marketplace cannot check items and purchases yet. An owner of this Home can allow it in Marketplace.".into(),
    };
    let text = words::cut(&words::outside(&text), 900);
    (!wants.is_empty()).then_some(Needed {
        text,
        can_allow,
        items: !items.is_empty(),
    })
}
