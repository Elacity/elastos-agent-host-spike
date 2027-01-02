//! The menu of the sign in the menu bar or tray. Both systems draw this list.

use crate::engine::{Ask, View};
use crate::words::Phase;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Line,
    /// Says something and cannot be pressed.
    Says(String),
    Does {
        name: &'static str,
        ask: Ask,
        /// A switch, and how it stands.
        on: Option<bool>,
    },
}

/// How the sign itself looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Running,
    Stopped,
    /// Something is under way, or something is wrong: look here.
    Look,
}

pub fn sign(phase: Phase) -> Sign {
    match phase {
        Phase::Running => Sign::Running,
        Phase::Stopped | Phase::New | Phase::Removed => Sign::Stopped,
        _ => Sign::Look,
    }
}

pub fn says(view: &View) -> String {
    match view.phase {
        Phase::New if view.version.is_empty() => "Home is not installed yet".into(),
        _ => view.title.clone(),
    }
}

pub fn items(view: &View) -> Vec<Item> {
    let does = |name, ask| Item::Does {
        name,
        ask,
        on: None,
    };
    let mut items = vec![Item::Says(says(view)), Item::Line];
    let working = matches!(
        view.phase,
        Phase::Installing | Phase::Removing | Phase::Stopping | Phase::Removed
    );
    items.push(match view.phase {
        Phase::Running | Phase::Starting | Phase::Stopped => does("Open Home", Ask::Open),
        Phase::New if view.version.is_empty() => does("Install Home…", Ask::Page),
        Phase::New => does("Install this icon…", Ask::Page),
        _ => does("Show me", Ask::Page),
    });
    if working {
        return items;
    }
    if view.phase == Phase::Trouble && view.removal_paused {
        items.push(does("Open Home", Ask::Open));
    }
    items.push(Item::Line);
    let running = matches!(
        view.phase,
        Phase::Running | Phase::Starting | Phase::Updating
    ) || view.running_during_trouble;
    match view.phase {
        Phase::New => {}
        Phase::Trouble if matches!(view.again, "" | "install") => {}
        Phase::Stopped | Phase::Trouble if !running => items.push(does("Start Home", Ask::Start)),
        _ => items.push(does("Stop Home", Ask::Stop)),
    }
    if view.phase != Phase::New {
        items.push(Item::Does {
            name: "Start with this computer",
            ask: Ask::StartWithComputer(!view.start_with),
            on: Some(view.start_with),
        });
        items.push(Item::Line);
        items.push(does("Remove Home…", Ask::AskRemove));
    }
    let quit = if running {
        "Stop Home and quit"
    } else {
        "Quit"
    };
    items.push(does(quit, Ask::Quit));
    items
}

/// A lasting number for each press, so that a menu that changed under the
/// finger never does something else than what stood there.
pub fn number(ask: &Ask) -> i32 {
    match ask {
        Ask::Open => 10,
        Ask::Page => 11,
        Ask::Start => 12,
        Ask::Stop => 13,
        Ask::StartWithComputer(_) => 14,
        Ask::AskRemove => 15,
        Ask::Quit => 16,
        Ask::Install { .. } | Ask::Remove { .. } | Ask::ShowLog => 0,
    }
}

pub fn pressed(view: &View, wanted: i32) -> Option<Ask> {
    items(view).into_iter().find_map(|item| match item {
        Item::Does { ask, .. } if wanted > 0 && number(&ask) == wanted => Some(ask),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::{of_phase, tests::plain, PHASES};

    fn view(phase: Phase) -> View {
        let mut view = View::new();
        view.phase = phase;
        view.title = of_phase(phase)[0].into();
        view
    }

    fn names(phase: Phase) -> Vec<String> {
        items(&view(phase))
            .into_iter()
            .map(|item| match item {
                Item::Line => "-".into(),
                Item::Says(text) => format!("({text})"),
                Item::Does { name, .. } => name.into(),
            })
            .collect()
    }

    #[test]
    fn the_menu_says_whether_home_runs_and_what_can_be_done() {
        assert_eq!(
            names(Phase::Running),
            [
                "(Home is running)",
                "-",
                "Open Home",
                "-",
                "Stop Home",
                "Start with this computer",
                "-",
                "Remove Home…",
                "Stop Home and quit"
            ]
        );
        assert_eq!(
            names(Phase::Stopped),
            [
                "(Home is stopped)",
                "-",
                "Open Home",
                "-",
                "Start Home",
                "Start with this computer",
                "-",
                "Remove Home…",
                "Quit"
            ]
        );
        assert_eq!(
            names(Phase::New),
            [
                "(Home is not installed yet)",
                "-",
                "Install Home…",
                "-",
                "Quit"
            ]
        );
        assert_eq!(
            names(Phase::Installing),
            ["(Home is moving in)", "-", "Show me"]
        );
        let mut trouble = view(Phase::Trouble);
        for again in ["start", "stop", "install", ""] {
            trouble.again = again;
            let start = pressed(&trouble, number(&Ask::Start));
            assert_eq!(
                start.is_some(),
                matches!(again, "start" | "stop"),
                "{again}"
            );
        }
        assert_eq!(sign(Phase::Running), Sign::Running);
        assert_eq!(sign(Phase::Stopped), Sign::Stopped);
        assert_eq!(sign(Phase::Trouble), Sign::Look);
    }

    #[test]
    fn a_menu_that_changed_under_the_finger_does_nothing_else() {
        let stop = number(&Ask::Stop);
        assert_eq!(pressed(&view(Phase::Running), stop), Some(Ask::Stop));
        assert_eq!(pressed(&view(Phase::Stopped), stop), None);
        for phase in PHASES {
            assert_eq!(pressed(&view(phase), 0), None);
            let mut numbers: Vec<_> = items(&view(phase))
                .iter()
                .filter_map(|item| match item {
                    Item::Does { ask, .. } => Some(number(ask)),
                    _ => None,
                })
                .collect();
            let count = numbers.len();
            numbers.sort_unstable();
            numbers.dedup();
            assert!(numbers.len() == count && !numbers.contains(&0), "{phase:?}");
        }
    }

    #[test]
    fn nothing_in_the_menu_removes_or_needs_a_hard_word() {
        for phase in PHASES {
            for item in items(&view(phase)) {
                match item {
                    Item::Does { name, ask, .. } => {
                        plain(name);
                        assert!(!matches!(ask, Ask::Remove { .. } | Ask::Install { .. }));
                    }
                    Item::Says(text) => plain(&text),
                    Item::Line => {}
                }
            }
        }
        let mut on = view(Phase::Running);
        on.start_with = true;
        let switch = Item::Does {
            name: "Start with this computer",
            ask: Ask::StartWithComputer(false),
            on: Some(true),
        };
        assert!(items(&on).contains(&switch));
    }
}
