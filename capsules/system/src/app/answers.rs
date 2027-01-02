//! What an answer of Home changes on the screen.

use super::*;

impl System {
    /// An answer of Home, for the call that `then` belongs to.
    pub fn answered(&mut self, then: &Then, answer: Answer) -> Vec<Step> {
        self.place = then.place();
        let mut steps = self.heard(then, answer);
        self.place = None;
        steps.extend(self.waited());
        steps
    }

    /// What waited and has to wait no longer. Some of it may change nothing, and
    /// then the next one goes.
    fn waited(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        let goes = |app: &Self| app.waits.iter().position(|what| !app.has_to_wait(what));
        while let Some(at) = goes(self) {
            let next = self.waits.remove(at);
            // Why something did not work is still to be read, unless the person
            // changed the same thing again.
            let again = control(&next) == self.changed.as_deref();
            let wrong = self.said.take().filter(|said| !said.good && !again);
            steps.extend(self.happened(&next));
            self.said = self.said.take().or(wrong);
        }
        steps
    }

    fn heard(&mut self, then: &Then, answer: Answer) -> Vec<Step> {
        match then {
            Then::Home => {
                // A look that began before a change does not undo it on the screen.
                if self.before.is_some() {
                    self.home.busy = false;
                    return Vec::new();
                }
                let before = self.home.is.as_ref().map(|home| home.update.clone());
                self.home.take(answer);
                if let (Some(before), Some(home)) = (before, &mut self.home.is) {
                    keep_progress(&before, &mut home.update);
                }
            }
            // Program makes the calls in order. Neither an earlier look nor
            // an earlier change can speak for a press that came after it.
            Then::Views if self.view_changes > 0 => self.views.busy = false,
            Then::Views | Then::ViewSet => {
                if *then == Then::ViewSet {
                    self.view_changes -= 1;
                    if self.view_changes > 0 {
                        return Vec::new();
                    }
                    if let Err(no) = &answer {
                        self.no(no);
                        return vec![self.look_views()];
                    }
                }
                let answer = answer.and_then(|value| match value["active"].as_str() {
                    Some("home-desk" | "home-gui" | "home-cli") => Ok(value),
                    _ => Err(No::odd()),
                });
                self.views.take(answer);
                self.view_known = self.views.wrong.is_none();
                if self
                    .view_wanted
                    .zip(self.known_views())
                    .is_some_and(|(id, views)| same_view(id, &views.active))
                {
                    self.view_wanted = None;
                    self.later.remove(&View);
                    if matches!(&self.said, Some(said) if said.section == View && !said.good) {
                        self.said = None;
                    }
                }
            }
            Then::Models => self.models.take(answer),
            Then::SharingStopped => match answer {
                Ok(_) => {
                    self.models.take(answer);
                    self.say("Sharing stopped.", true);
                }
                // Whether it ended nobody knows, so Home is asked.
                Err(no) => {
                    self.no(&no);
                    return vec![self.look_models()];
                }
            },
            Then::Agents if self.agent_busy.is_some() => self.agents.busy = false,
            Then::Agents => {
                self.agents.take(answer);
                self.agents_received();
            }
            Then::Speed => self.speed.take(answer),
            Then::AgentMade(..) | Then::AgentSet(_) | Then::AgentStopped(_) => {
                return self.agent_answered(then, answer);
            }
            Then::Chains => {
                // Without a new list no chain is asked anew.
                let came = answer.is_ok();
                self.chains.take(answer);
                if !came {
                    return Vec::new();
                }
                let ids = self.chains.is.iter().flat_map(|all| &all.chains);
                let ids: Vec<_> = ids.map(|chain| chain.id.clone()).collect();
                let now = &mut self.chain;
                now.retain(|id, _| ids.contains(id));
                return ids.iter().filter_map(|id| self.ask_chain(id)).collect();
            }
            Then::Chain(id) => {
                let now = self.chain.entry(id.clone()).or_default();
                // A look that began before a start or a stop says how it was.
                if now.doing.is_some() {
                    return Vec::new();
                }
                now.busy = false;
                now.state = Some(match data::read(answer) {
                    Ok(state) => state,
                    // Nobody knows how it is now, so it is not said to be online.
                    // What can be done with it is as it was.
                    Err(_) => ChainState {
                        id: id.clone(),
                        online: false,
                        block: None,
                        ..now.state.take().unwrap_or_default()
                    },
                });
            }
            Then::ChainSet(id) => {
                let now = self.chain.entry(id.clone()).or_default();
                let doing = now.doing.take().unwrap_or_default();
                now.busy = false;
                match data::read(answer) {
                    Ok(state) => now.state = Some(state),
                    Err(no) => {
                        now.wrong = format!("Home could not {doing} it. {}", no.said);
                        return self.ask_chain(id).into_iter().collect();
                    }
                }
            }
            Then::Parts(page, version) => {
                if *version == self.parts.version {
                    self.take_parts(*page, answer);
                    return self.wished("parts", *page);
                }
            }
            Then::Part(id) => {
                if self.parts.open.as_ref() == Some(id) {
                    self.parts.detail.take(answer);
                }
            }
            Then::Plan(part, operation) => {
                let list = &mut self.parts;
                if list.open.as_ref() == Some(part) && list.operation.as_ref() == Some(operation) {
                    list.plan.take(answer);
                }
            }
            Then::Asked(part, operation) => {
                let list = &mut self.parts;
                let same =
                    list.open.as_ref() == Some(part) && list.operation.as_ref() == Some(operation);
                if same {
                    list.plan.busy = false;
                }
                match answer {
                    Ok(_) if same => self.parts.asked = true,
                    // Another part or operation is in front by now.
                    Ok(_) => self.say(
                        format!("Sent to Inbox for approval: {operation} of {part}."),
                        true,
                    ),
                    Err(no) => self.no(&no),
                }
            }
            Then::Sharing(page, version) => {
                return self.take_contacts(*page, *version, false, answer)
            }
            Then::RefreshContact(version) => return self.take_contacts(0, *version, true, answer),
            Then::Offer { done, models, mine } => {
                if let (Ok(_), Some((id, on))) = (&answer, mine) {
                    // The words about it and the switch change in one picture.
                    let all = self
                        .sharing
                        .is
                        .iter_mut()
                        .flat_map(|sharing| &mut sharing.mine);
                    for mine in all.filter(|mine| mine.offer_id == *id) {
                        mine.shared = *on;
                    }
                }
                return self.offered(done, *models, answer);
            }
            Then::Saved(_, done) => {
                if let Some(step) = self.pull_goes_on(answer.is_ok()) {
                    return vec![pause(PULL_REST), step];
                }
                self.saved(answer.map(|_| ()), done);
            }
            Then::Channel(done) => {
                let changed = answer.is_ok();
                self.saved(answer.map(|_| ()), done);
                if changed {
                    // The old offer belongs to the previous channel, even if the read fails.
                    if let Some(home) = &mut self.home.is {
                        home.update = data::Update {
                            configured: home.source.configured,
                            ..Default::default()
                        };
                    }
                    self.home.busy = true;
                    return vec![look(json!({"home": null}), Then::Home)];
                }
            }
            Then::Background(done) => {
                self.picture_busy = false;
                let now = data::read::<Background>(answer);
                if let Some(step) = self.pull_goes_on(now.is_ok()) {
                    return vec![pause(PULL_REST), step];
                }
                if let (Ok(now), Some(home)) = (&now, &mut self.home.is) {
                    home.background = now.clone();
                }
                self.saved(now.map(|_| ()), done);
            }
            Then::Community => {
                let now = data::read::<data::Community>(answer);
                let mut done = "";
                if let (Ok(now), Some(home)) = (&now, &mut self.home.is) {
                    done = match now.joined {
                        true => "Community rejoined. Public keeps its saved setting.",
                        false => {
                            "Community and Public stopped on this Home. Home still exchanges news \
                             of published apps with other Homes, and they can see its address."
                        }
                    };
                    home.community = Some(now.clone());
                }
                self.saved(now.map(|_| ()), done);
            }
            Then::Presence => {
                let now = data::read::<data::Presence>(answer);
                if let (Ok(now), Some(home)) = (&now, &mut self.home.is) {
                    home.presence = Some(now.clone());
                }
                self.saved(now.map(|_| ()), "");
            }
            Then::Checks => {
                let now = data::read::<Checks>(answer);
                if let (Ok(now), Some(home)) = (&now, &mut self.home.is) {
                    home.update.checks = Some(now.clone());
                }
                self.saved(now.map(|_| ()), "");
            }
            Then::Opened => {
                if let Err(no) = answer {
                    self.no(&no);
                }
            }
            Then::Nothing => {}
        }
        Vec::new()
    }

    /// What became of something that the person asked of an agent.
    fn agent_answered(&mut self, then: &Then, answer: Answer) -> Vec<Step> {
        self.agent_busy = None;
        let step = self.agent_step.take();
        let now = match data::read::<data::Agents>(answer) {
            Ok(now) => now,
            Err(no) => {
                if is_open(&no) {
                    self.agent_again = step;
                }
                // Home refused, so it is not under way either.
                if let (Then::AgentStopped(id), false) = (then, is_open(&no)) {
                    self.stopped.remove(id);
                }
                self.no(&no);
                return vec![self.look_agents()];
            }
        };
        match then {
            Then::AgentMade(name, app) => {
                // What the person wrote since is for the next agent.
                self.new_agent.asked = None;
                if self.new_agent.name.trim() == name && self.new_agent.app == *app {
                    self.new_agent = NewAgent::default();
                }
                let made = format!("The agent {name} is made. It is off until you turn it on.");
                self.say(made, true);
            }
            Then::AgentStopped(id) => {
                let unknown = now.unknown.iter();
                let unknown = unknown.map(|step| format!("{} {}", step.step, step.end));
                let end = Stopped {
                    stopping: now.stopping,
                    unknown: unknown.collect(),
                };
                self.stopped.insert(id.clone(), end);
            }
            _ => {}
        }
        (self.agents.is, self.agents.wrong, self.agents.busy) = (Some(now), None, false);
        self.agents_received();
        Vec::new()
    }

    /// Apply the same defaults and stop updates after a change or a refresh.
    fn agents_received(&mut self) {
        let Some(agents) = &mut self.agents.is else {
            return;
        };
        // The menu and a form sent without a choice both use the first app.
        if let Some(apps) = &mut agents.apps {
            apps.sort_by_key(|app| app != "helper");
        }
        // Keep the local stop while the session runs. Home reports any
        // remaining step on the row after the session ends.
        let runs = |id: &str| agents.agents.iter().any(|it| it.id == id && it.running);
        for (id, end) in &mut self.stopped {
            end.stopping &= runs(id);
        }
        self.stopped
            .retain(|_, end| end.stopping || !end.unknown.is_empty());
        let there = |id: &String| agents.agents.iter().any(|it| it.id == *id);
        self.started.retain(there);
    }

    /// The end of a change that the screen already shows. Home's no puts back
    /// what was there before.
    fn saved(&mut self, end: Result<(), No>, done: &str) {
        let before = self.before.take();
        match end {
            Ok(()) if done.is_empty() => {}
            Ok(()) => self.say(done, true),
            Err(no) => {
                if let Some(before) = before {
                    self.home.is = Some(before);
                }
                self.no(&no);
            }
        }
    }

    fn take_parts(&mut self, page: u32, answer: Answer) {
        match data::read::<Parts>(answer) {
            Ok(parts) => {
                self.parts.total = parts.total;
                self.parts.pages.insert(page, parts.parts);
                self.parts.detail.wrong = None;
            }
            Err(no) => self.no(&no),
        }
    }

    fn take_contacts(
        &mut self,
        page: u32,
        version: u64,
        refresh: bool,
        answer: Answer,
    ) -> Vec<Step> {
        if version != self.contacts.version {
            return Vec::new();
        }
        self.sharing.busy = self.offering;
        let sharing = match data::read::<data::Sharing>(answer) {
            Ok(sharing) => sharing,
            Err(no) => {
                self.sharing.wrong = Some(no.clone());
                self.no(&no);
                let mut steps = self.wished("people", page);
                steps.extend(self.missed());
                return steps;
            }
        };
        if refresh {
            // All contacts may have shown the old rows while this answer was pending.
            self.contacts.version += 1;
            self.contacts.pages.clear();
            self.wishes.retain(|wish| wish.list != "people");
        }
        let asked = page;
        // Home may answer with another page: the one where the open contact is.
        let page = u32::try_from(sharing.page).unwrap_or(page);
        let pages = u32::try_from(sharing.pages).unwrap_or(1).max(1);
        let here = sharing.people.len() as u32;
        let total = sharing.total.map(|total| total as u32);
        self.contacts.total = total.unwrap_or((pages - 1) * PAGE + here);
        self.contacts.pages.insert(page, sharing.people.clone());
        (self.sharing.is, self.sharing.wrong) = (Some(sharing), None);
        // Somebody who is no contact any more has no page.
        if self.contacts.open.is_some() && self.person().is_none() {
            self.contacts.open = None;
        }
        let mut steps = self.wished("people", asked);
        steps.extend(self.models_still_come());
        steps.extend(self.missed());
        steps
    }

    /// The look at the contact that is open, for a change that came during the
    /// one before.
    fn missed(&mut self) -> Option<Step> {
        let wanted = self.contacts.again && self.contacts.open.is_some() && !self.sharing.busy;
        wanted.then(|| self.ask_contacts(0, true))
    }

    /// The contact's Home names its models a moment later.
    fn models_still_come(&mut self) -> Vec<Step> {
        if self.contacts.looks == 0 {
            return Vec::new();
        }
        let named = |person: &Person| person.offers.iter().any(|theirs| !theirs.models.is_empty());
        if self.person().is_none_or(named) {
            self.contacts.looks = 0;
            return Vec::new();
        }
        self.contacts.looks -= 1;
        if self.contacts.looks == 0 {
            let who = self.person().map(view::name_of).unwrap_or_default();
            self.say(
                format!(
                    "{who}'s Home has not answered yet, or names no model for you. Look again \
                     later."
                ),
                false,
            );
            return Vec::new();
        }
        vec![pause(750), self.ask_contacts(0, true)]
    }

    fn offered(&mut self, done: &str, models: bool, answer: Answer) -> Vec<Step> {
        (self.sharing.busy, self.offering) = (false, false);
        match answer {
            Ok(_) => self.say(done, true),
            Err(no) => {
                self.no(&no);
                self.contacts.looks = 0;
            }
        }
        let mut steps = Vec::new();
        if models && self.contacts.looks > 0 {
            steps.push(pause(750));
        }
        steps.push(self.ask_contacts(0, true));
        steps
    }
}

/// Whether nobody knows if Home did it, so that the same can be asked again.
fn is_open(no: &No) -> bool {
    matches!(no.code.as_str(), "failed" | "timeout" | "odd")
}

/// An update whose counters are missing for a moment has not lost what it got.
fn keep_progress(before: &data::Update, now: &mut data::Update) {
    let moves = |update: &data::Update| {
        update.running && ["staging", "downloading", "verifying"].contains(&update.phase.as_str())
    };
    if moves(before) && moves(now) && before.to == now.to {
        now.done = before.done.max(now.done);
    }
}
