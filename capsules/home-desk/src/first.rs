//! The first day: what a person would like to do first, and what setup still
//! lacks. The question stays until the person puts it away, and does not come
//! again then. An app that is opened from outside goes before it. The Recovery
//! Kit is a reminder and never lies over an app.
use crate::desk::Desk;
use crate::news::Notice;
use crate::places::ASSISTANT;
use crate::scene::{button, text, theirs};
use crate::windows::{app_icon, ROOM};
use elastos_home_desk::{
    Cell, CellKind, Facts, Panel, PanelKind, Part, Ready, SettingsPage, Shape, Sound, Want,
};

pub const REMINDER: &str = "reminder";

#[derive(Default)]
pub struct First {
    /// The question is on the screen.
    pub asks: bool,
    /// Something was opened from outside before the person answered. The
    /// question comes back when that is gone.
    waits: bool,
    /// System shows the step that saves the Recovery Kit.
    pub saving: Option<u64>,
    /// The reminder came up already since this desktop was opened.
    reminded: bool,
}

pub fn finished(facts: &Facts) -> bool {
    facts.profile == Ready::Ready && facts.recovery == Ready::Ready
}

fn unknown(facts: &Facts) -> bool {
    facts.profile == Ready::Unknown || facts.recovery == Ready::Unknown
}

/// What the list under the clock says as long as something is left to do.
fn left_to_do(facts: &Facts) -> Option<(&'static str, &'static str)> {
    if finished(facts) {
        return None;
    }
    Some(if unknown(facts) {
        (
            say!("home-desk.check_home_setup"),
            say!("home-desk.open_system_to_check_setup"),
        )
    } else if facts.recovery == Ready::Unfinished {
        // Only the kit that the person used has the Wallet accounts that are
        // not here yet.
        (
            say!("home-desk.recovery_is_not_finished"),
            say!("home-desk.import_the_same_recovery_kit_again_in_system"),
        )
    } else if facts.profile != Ready::Ready {
        (
            say!("home-desk.continue_recovery"),
            say!("home-desk.open_system_to_finish_setup_or_restore_your"),
        )
    } else if facts.recovery == Ready::Outdated {
        (
            say!("home-desk.save_a_new_recovery_kit"),
            say!("home-desk.your_last_recovery_kit_does_not_have"),
        )
    } else {
        (
            say!("home-desk.save_your_recovery_kit"),
            say!("home-desk.download_your_recovery_kit_in_system_and_keep"),
        )
    })
}

impl Desk {
    /// The wishes that this Home can grant, as they stand in the question.
    fn wishes(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        let Some(facts) = &self.facts else {
            return Vec::new();
        };
        // Without models of its own, this Home sends what is written to a model
        // of somebody else.
        let assistant = if facts.models {
            say!("home-desk.what_you_write_stays_on_the_computer_that")
        } else {
            say!("home-desk.with_an_online_model_and_a_key_of_your_own")
        };
        let wishes = [
            (
                "people",
                say!("home-desk.invite_a_friend"),
                say!("home-desk.write_to_each_other_just_you_two"),
            ),
            (
                "library",
                say!("home-desk.bring_in_photos_and_files"),
                say!("home-desk.only_you_can_open_them"),
            ),
            (ASSISTANT, say!("home-desk.ask_the_assistant"), assistant),
        ];
        // Nobody can be invited from a Home that has no way to other Homes.
        let here = |id: &str| self.app_here(id) && (id != "people" || facts.others);
        wishes.into_iter().filter(|(id, ..)| here(id)).collect()
    }

    pub(crate) fn follow_setup(&mut self) {
        let Some(facts) = self.facts.as_ref().filter(|_| self.begun) else {
            return;
        };
        let ready = facts.profile == Ready::Ready;
        let missing = ready && facts.recovery == Ready::Missing;
        let quiet = facts.look.focus;
        self.news.remind(left_to_do(facts));
        if finished(facts) {
            self.reminder = None;
        }
        // The passphrase comes first: without it a new Home has no Profile yet.
        let asks = ready && self.places.kept.first_wish_due && !self.wishes().is_empty();
        if asks && !self.first.asks && !self.first.waits {
            // It lies over no app, not over one of the last time either.
            if self.shows_an_app() {
                self.first.waits = true;
            } else {
                self.first.asks = true;
                self.keyboard(Some("panel".into()));
            }
        }
        // Who has no kit at all reads it once each time their desktop opens.
        if !std::mem::replace(&mut self.first.reminded, true) && missing && !asks && !quiet {
            self.reminder = Some(Notice {
                id: REMINDER.into(),
                title: say!("home-desk.save_your_recovery_kit").into(),
                text: say!("home-desk.it_brings_back_your_name_your_people_and_your").into(),
                button: say!("home-desk.save"),
                start: 0,
            });
            self.want(Want::Sound(Sound::Notice));
        }
    }

    /// Somebody else opened something: Home, a link or another app. The person
    /// has not answered by that.
    pub(crate) fn step_aside_first(&mut self) {
        self.first.waits |= std::mem::take(&mut self.first.asks);
    }

    fn shows_an_app(&self) -> bool {
        let beside = self.windows.space() == ROOM || self.inbox.shown || self.wallet.shown;
        beside || !self.windows.all().is_empty()
    }

    /// The desktop is empty again.
    pub(crate) fn ask_first_again(&mut self) {
        if self.first.waits && !self.shows_an_app() {
            self.first.waits = false;
            self.follow_setup();
        }
    }

    /// The first press ends the question for good.
    pub(crate) fn end_first(&mut self) -> bool {
        if !std::mem::take(&mut self.first.asks) {
            return false;
        }
        self.places.kept.first_wish_due = false;
        // An earlier Home reads this one, and does not bring its own list back.
        self.places.kept.setup_reminder_dismissed = true;
        self.places.changed = true;
        true
    }

    pub(crate) fn press_wish(&mut self, what: &str) {
        self.end_first();
        if what == "around" {
            self.keyboard(Some("bar.home".into()));
        } else {
            self.open_app(what, false);
        }
    }

    /// Chat needs a Profile. System is where one is made or brought back.
    pub(crate) fn hold_for_setup(&mut self, id: &str) -> bool {
        let ready = self.facts.as_ref().map(|facts| facts.profile);
        if id != "chat-room" || ready.is_none() || ready == Some(Ready::Ready) {
            return false;
        }
        self.finish_setup();
        true
    }

    /// The step that is next: in System, or the Recovery Kit itself.
    pub(crate) fn finish_setup(&mut self) {
        let Some(facts) = &self.facts else { return };
        if !self.app_here("system") || self.first.saving.is_some() {
            return;
        }
        let save = facts.profile == Ready::Ready
            && !matches!(facts.recovery, Ready::Unknown | Ready::Unfinished);
        if !save {
            self.open_settings(SettingsPage::Security);
            return;
        }
        // Home's own page saves it. The app of the same name cannot.
        self.open_settings(SettingsPage::Security);
        let mut windows = self.windows.of("system").into_iter();
        let page = windows.find(|window| window.system_page);
        if let Some(id) = page.map(|window| window.id.clone()) {
            self.first.saving = Some(self.want(Want::SaveRecoveryKit { id }));
        }
    }

    pub(crate) fn first_card(&self) -> Panel {
        let wish = |(id, title, more): (&str, &str, &str)| Cell {
            detail: more.into(),
            icon: Some(app_icon(id)),
            ..button(&format!("wish.{id}"), title)
        };
        let part = |shape, cells| Part {
            label: String::new(),
            shape,
            cells,
        };
        let wishes = self.wishes().into_iter().map(wish).collect();
        let start = match self.facts.as_ref().and_then(|facts| facts.starts) {
            Some(true) => say!("home-desk.home_auto_on").to_string(),
            Some(false) => say!("home-desk.home_auto_off").to_string(),
            // Only a terminal starts a Home without an icon.
            None => format!(
                say!("home-desk.home_does_not_start_with_its_computer_after_a"),
                command = theirs("elastos home --browser")
            ),
        };
        Panel {
            id: "first".into(),
            kind: PanelKind::Welcome,
            label: say!("home-desk.what_would_you_like_to_do_first").into(),
            near: None,
            at: None,
            modal: true,
            field: None,
            parts: vec![
                part(Shape::Rows, wishes),
                part(
                    Shape::Line,
                    vec![button("wish.around", say!("home-desk.just_look_around"))],
                ),
                part(
                    Shape::Rows,
                    vec![Cell {
                        kind: CellKind::Text,
                        ..text(&start, "")
                    }],
                ),
            ],
            chosen: None,
        }
    }
}
