//! What the app looks at by itself, and what a person looks for.

use super::*;

impl System {
    pub fn known_views(&self) -> Option<&Views> {
        self.views.is.as_ref().filter(|_| self.view_known)
    }

    /// Home lists the views it can start. An old or empty list says too little.
    pub fn view_closed(&self, id: &str) -> bool {
        let Some(all) = self.known_views() else {
            return false;
        };
        !all.views.is_empty()
            && !all
                .views
                .iter()
                .any(|view| same_view(id, &view.id) && view.can_open)
    }

    /// Home says that something changed. What is in front is asked for again,
    /// unless the person is in the middle of something.
    pub fn changed_elsewhere(&mut self) -> Vec<Step> {
        let listed = self.section == Sharing && self.contacts.open.is_none();
        let paged = listed || self.section == Details;
        if self.section == Sharing && self.sharing.busy {
            self.contacts.again = !paged;
            return Vec::new();
        }
        match self.is_settled() && !paged {
            true => self.look_again(),
            // The view can change while another section saves a setting.
            false if self.section == View => {
                self.view_known = false;
                vec![self.look_views()]
            }
            false => Vec::new(),
        }
    }

    /// The person is in the middle of nothing.
    fn is_settled(&self) -> bool {
        self.question.is_none() && self.before.is_none() && !self.picture_busy
    }

    fn updates_now(&self) -> bool {
        let home = self.home.is.as_ref();
        home.is_some_and(|home| home.update.running)
    }

    /// While an update runs, its progress is worth another look.
    pub fn wants_look(&self) -> bool {
        self.shown && self.section == Updates && self.updates_now() && !self.home.busy
    }

    fn waiting_for_contact(&self) -> bool {
        self.person()
            .is_some_and(|person| person.offers.iter().any(|offer| offer.state == "requested"))
    }

    /// Whether what stands in front changes by itself.
    fn moves(&self) -> bool {
        match self.section {
            Sharing if self.waiting_for_contact() => true,
            Models => {
                let here = self.models.is.iter().flat_map(|models| &models.here);
                here.flatten()
                    .any(|model| matches!(model.state.as_str(), "getting" | "ending" | "finishing"))
            }
            Agents => {
                let agents = self.agents.is.iter().flat_map(|all| &all.agents);
                !self.started.is_empty()
                    || self.stopped.values().any(|end| end.stopping)
                    || agents
                        .into_iter()
                        .any(|agent| agent.running || agent.stopping || agent.goes_on)
            }
            Updates => self.wants_look(),
            _ => self.updates_now(),
        }
    }

    /// After how many milliseconds without a word of the person the app looks
    /// again. Never while nobody can see it.
    pub fn wakes_in(&self) -> Option<u64> {
        self.shown.then(|| match self.moves() {
            true => SOON,
            false => NOW_AND_THEN,
        })
    }

    /// That time is over. What stands in front is asked for again, but nothing
    /// that would take a list from under a person's eyes.
    pub fn wakes(&mut self) -> Vec<Step> {
        if !self.shown || !self.is_settled() {
            return Vec::new();
        }
        match self.section {
            Sharing if self.waiting_for_contact() => {
                if self.sharing.busy {
                    return Vec::new();
                }
                self.look_again()
            }
            View => vec![self.look_views()],
            Models => vec![self.look_models()],
            Agents => vec![self.look_agents()],
            _ => vec![self.look_home()],
        }
    }

    /// The first section with these words is shown at once, when the one in
    /// front has none of them. On a phone the list of sections stays in front.
    pub(super) fn search(&mut self, text: &str) -> Vec<Step> {
        self.find = text.into();
        let found = self.found();
        if self.find.trim().is_empty() || found.contains(&self.section) {
            return Vec::new();
        }
        let Some(first) = found.first() else {
            return Vec::new();
        };
        let open = self.open;
        let steps = self.go(*first);
        self.open = open;
        steps
    }

    /// The sections that fit what the person looks for: by their names, by what
    /// people call them and by what Home said of them, or else by any word that
    /// stands in one.
    pub fn found(&self) -> Vec<Section> {
        let all = Section::ALL.into_iter().filter(|it| self.offers(*it));
        let all: Vec<_> = all.collect();
        let named = all.iter().copied();
        let named: Vec<_> = named
            .filter(|section| section.fits(&self.find, &self.names_in(*section)))
            .collect();
        if !named.is_empty() {
            return named;
        }
        let find = self.find.trim().to_lowercase();
        let says = |section: &Section| {
            let words = view::words_of(self, *section).to_lowercase();
            words.contains(&find)
        };
        all.into_iter().filter(says).collect()
    }

    /// The names that a person gave or knows, by section.
    fn names_in(&self, section: Section) -> String {
        let names: Vec<&str> = match section {
            Accounts => {
                let you = self.home.is.iter().map(|home| &home.you);
                you.flat_map(|you| {
                    std::iter::once(&you.name).chain(you.people.iter().map(|it| &it.name))
                })
                .map(String::as_str)
                .collect()
            }
            Sharing => {
                let people = self.contacts.pages.values().flatten();
                people.map(|person| person.name.as_str()).collect()
            }
            Models => {
                let models = self.models.is.as_ref();
                let here = models.into_iter().flat_map(|all| all.here.iter().flatten());
                let hosted = models
                    .into_iter()
                    .flat_map(|all| all.hosted.iter().flatten());
                let hosted = hosted.flat_map(|model| [&model.name, &model.model]);
                here.map(|model| &model.name)
                    .chain(hosted)
                    .map(String::as_str)
                    .collect()
            }
            Agents => {
                let agents = self.agents.is.iter().flat_map(|all| &all.agents);
                agents.map(|agent| agent.name.as_str()).collect()
            }
            Device => {
                let chains = self.chains.is.iter().flat_map(|all| &all.chains);
                chains
                    .flat_map(|chain| [chain.name.as_str(), &chain.symbol])
                    .collect()
            }
            _ => Vec::new(),
        };
        names.join(" ")
    }
}
