//! Moving things without a mouse. "Move" in a menu lifts a window, an icon or
//! an app of the Dock. The arrow keys move it, Enter keeps it where it is and
//! Escape puts it back. Every new place is said.
use crate::desk::Desk;
use crate::rules::{ICON_STEP_X, ICON_STEP_Y, LEAST_H, LEAST_W};
use crate::scene::theirs;
use elastos_home_desk::{Key, Moving, Placed, Px, Rect, Spot};

const STEP: Px = 24;
const SMALL: Px = 4;
const SMALL_ICON: Px = 8;

#[derive(Clone, Debug, PartialEq)]
enum Thing {
    Window {
        id: String,
        sized: bool,
        /// Where it goes back to.
        placed: Placed,
        free: Rect,
    },
    Icon {
        entry: String,
        before: Option<Spot>,
    },
    Dock {
        app: String,
        before: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    thing: Thing,
    title: String,
    /// The words for where it is now.
    text: String,
}

fn step(key: Key) -> Option<(Px, Px, bool)> {
    Some(match key {
        Key::Left => (-1, 0, false),
        Key::Right => (1, 0, false),
        Key::Up => (0, -1, false),
        Key::Down => (0, 1, false),
        Key::SmallLeft => (-1, 0, true),
        Key::SmallRight => (1, 0, true),
        Key::SmallUp => (0, -1, true),
        Key::SmallDown => (0, 1, true),
        _ => return None,
    })
}

fn place_words(x: Px, y: Px) -> String {
    format!(
        say!("home-desk.x_from_the_left_y_from_the_top"),
        x = x,
        y = y
    )
}

impl Desk {
    fn hold(&mut self, thing: Thing, title: &str) {
        self.end_moving(true);
        let title = theirs(title);
        let what = match thing {
            Thing::Window { sized: true, .. } => say!("home-desk.resizing"),
            _ => say!("home-desk.moving"),
        };
        let text = format!(
            say!("home-desk.what_title_arrow_keys_move_enter_keeps_it"),
            what = what,
            title = title
        );
        self.say = text.clone();
        self.held = Some(Held { thing, title, text });
        self.keyboard(self.held_id());
    }

    /// The element that is held.
    fn held_id(&self) -> Option<String> {
        self.held.as_ref().map(|held| match &held.thing {
            Thing::Window { id, .. } => id.clone(),
            Thing::Icon { entry, .. } => format!("icon.{entry}"),
            Thing::Dock { app, .. } => format!("dock.app.{app}"),
        })
    }

    pub(crate) fn moving(&self) -> Option<Moving> {
        let id = self.held_id()?;
        let text = self.held.as_ref()?.text.clone();
        Some(Moving { id, text })
    }

    pub(crate) fn hold_window(&mut self, id: &str, sized: bool) {
        self.show_window(id);
        let Some(window) = self.windows.get(id) else {
            return;
        };
        if window.placed == Placed::FullScreen || self.phone() {
            return;
        }
        let thing = Thing::Window {
            id: id.into(),
            sized,
            placed: window.placed,
            free: window.free,
        };
        let title = self.windows.title(window);
        let area = self.area();
        self.windows.put(id, Placed::Free, area);
        self.hold(thing, &title);
    }

    pub(crate) fn hold_icon(&mut self, entry: &str) {
        if !self.entry_here(entry) {
            return;
        }
        let thing = Thing::Icon {
            entry: entry.into(),
            before: self.places.kept.desktop.get(entry).copied(),
        };
        let title = self.entry_label(entry);
        self.hold(thing, &title);
    }

    pub(crate) fn hold_pin(&mut self, app: &str) {
        let thing = Thing::Dock {
            app: app.into(),
            before: self.places.kept.taskbar.clone(),
        };
        let title = self.app_title(app);
        self.hold(thing, &title);
    }

    /// Enter and any press keep it where it is. Escape puts it back.
    pub(crate) fn end_moving(&mut self, keep: bool) -> bool {
        let Some(held) = self.held.take() else {
            return false;
        };
        let title = held.title;
        let back = match held.thing {
            Thing::Window {
                id, placed, free, ..
            } => {
                if !keep {
                    let area = self.area();
                    self.windows.put_back(&id, placed, free, area);
                }
                id
            }
            Thing::Icon { entry, before } => {
                if !keep {
                    self.places.put_back(&entry, before);
                }
                format!("icon.{entry}")
            }
            Thing::Dock { app, before } => {
                if !keep {
                    self.places.changed = true;
                    self.places.kept.taskbar = before;
                }
                format!("dock.app.{app}")
            }
        };
        self.say = if keep {
            format!(say!("home-desk.title_stays_here"), title = title)
        } else {
            format!(say!("home-desk.title_is_back_in_its_place"), title = title)
        };
        self.keyboard(Some(back));
        true
    }

    /// True when the key was for what is held.
    pub(crate) fn move_held(&mut self, key: Key) -> bool {
        let Some(held) = self.held.clone() else {
            return false;
        };
        match key {
            Key::Enter => return self.end_moving(true),
            Key::Escape => return self.end_moving(false),
            _ => {}
        }
        let Some((dx, dy, small)) = step(key) else {
            return false;
        };
        let area = self.area();
        let words = match &held.thing {
            Thing::Window { id, sized, .. } => {
                let by = if small { SMALL } else { STEP };
                let Some(window) = self.windows.get(id) else {
                    return self.end_moving(true);
                };
                let now = window.place;
                let to = if *sized {
                    Rect {
                        w: (now.w + dx * by).max(LEAST_W),
                        h: (now.h + dy * by).max(LEAST_H),
                        ..now
                    }
                } else {
                    Rect {
                        x: now.x + dx * by,
                        y: now.y + dy * by,
                        ..now
                    }
                };
                // By keyboard a window always stays wholly on the screen.
                let to = area.fit(to, false);
                self.windows.place(id, to, area);
                if *sized {
                    format!(say!("home-desk.to_wide_to_2_high"), to = to.w, to_2 = to.h)
                } else {
                    place_words(to.x, to.y)
                }
            }
            Thing::Icon { entry, .. } => {
                let (x, y) = if small {
                    (SMALL_ICON, SMALL_ICON)
                } else {
                    (ICON_STEP_X, ICON_STEP_Y)
                };
                let Some(facts) = self.facts.clone() else {
                    return false;
                };
                let now = self.places.spot(entry, &facts, area);
                let to = area.icon(Spot {
                    x: now.x + dx * x,
                    y: now.y + dy * y,
                });
                self.places.put_icon(entry, to);
                place_words(to.x, to.y)
            }
            Thing::Dock { app, .. } => {
                let Some(facts) = self.facts.clone() else {
                    return false;
                };
                let shown: Vec<_> = self
                    .places
                    .pins(&facts)
                    .iter()
                    .map(|a| a.id.clone())
                    .collect();
                let at = shown.iter().position(|id| id == app).unwrap_or(0);
                let to = at as Px + dx;
                if dx != 0 && (0..shown.len() as Px).contains(&to) {
                    self.places.pin(app, to as usize, &facts);
                }
                let pins = self.places.pins(&facts);
                let at = pins.iter().position(|pin| pin.id == *app).unwrap_or(0);
                format!(
                    say!("home-desk.number_at_of_pins"),
                    at = at + 1,
                    pins = pins.len()
                )
            }
        };
        let text = format!("{}: {words}", held.title);
        self.say = text.clone();
        self.held = Some(Held { text, ..held });
        self.keyboard(self.held_id());
        true
    }
}
