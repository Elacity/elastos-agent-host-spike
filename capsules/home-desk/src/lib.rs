//! Home's desktop as a sealed view.
//!
//! It decides which windows there are and where they stand, what is in the
//! Dock, what a search finds and what the menus offer. It holds no right, sees
//! no address and no session, and draws nothing: Home's page draws its
//! [`elastos_home_desk::Scene`] and tells it what a person did. So a mistake
//! in this program can show a wrong desktop, and nothing else.
#[macro_use]
mod words_en;

mod desk;
mod find;
mod first;
mod letters;
mod menus;
mod moving;
mod news;
mod panels;
mod places;
mod rules;
mod scene;
mod windows;

#[cfg(target_arch = "wasm32")]
mod guest;
#[cfg(test)]
mod tests;

pub use desk::Desk;
use elastos_home_desk::{Scene, Turn, MAX_CELLS, MAX_ICONS, MAX_PAGES};

/// The view: one desktop for each page that a person has open.
#[derive(Default)]
pub struct View {
    /// The page that was used last stands at the end.
    pages: Vec<(String, Desk)>,
}

impl View {
    /// The answer to one message of Home: the scene in the bytes that `show`
    /// takes. A message that cannot be read changes nothing.
    pub fn answer(&mut self, message: &[u8]) -> Option<Result<Vec<u8>, String>> {
        let turn = Turn::decode(message).ok()?;
        let page = turn.page.clone();
        let known = self.pages.iter().position(|(name, _)| *name == page);
        let mut desk = match known {
            Some(at) => self.pages.remove(at).1,
            None if turn.turn == 1 => Desk::new(),
            None => {
                let lost = Scene {
                    page,
                    turn: turn.turn,
                    lost: true,
                    ..Scene::default()
                };
                return Some(lost.encode());
            }
        };
        // A turn that Home sent twice happened once.
        if turn.turn > desk.turn {
            desk.take(turn);
        }
        let scene = encoded(shown(&desk, &page));
        if self.pages.len() >= MAX_PAGES {
            self.pages.remove(0);
        }
        self.pages.push((page, desk));
        Some(scene)
    }
}

/// The bytes of the scene. Each part of it can be within its limit and the
/// whole be too long for Home. Then it says less, and never nothing.
fn encoded(mut scene: Scene) -> Result<Vec<u8>, String> {
    loop {
        match scene.encode() {
            Err(_) if scene.check().is_ok() && shorten(&mut scene) => {}
            answer => return answer,
        }
    }
}

/// Leaves out the second line of each row first, and then what a search still
/// finds. The answer is whether there was something to leave out.
fn shorten(scene: &mut Scene) -> bool {
    let parts = scene.panels.iter_mut().flat_map(|panel| &mut panel.parts);
    let mut parts: Vec<_> = parts.collect();
    let mut shorter = false;
    for cell in parts.iter_mut().flat_map(|part| &mut part.cells) {
        shorter |= !std::mem::take(&mut cell.detail).is_empty();
    }
    if shorter {
        return true;
    }
    for part in parts {
        shorter |= halve(&mut part.cells);
    }
    shorter | halve(&mut scene.icons) | halve(&mut scene.dock.items)
}

fn halve<T>(list: &mut Vec<T>) -> bool {
    let more = list.len() > 16;
    if more {
        list.truncate(list.len() / 2);
    }
    more
}

/// The scene within the limits. A Home with more than fits shows less, and
/// never nothing.
fn shown(desk: &Desk, page: &str) -> Scene {
    let mut scene = desk.scene();
    scene.page = page.into();
    scene.icons.truncate(MAX_ICONS);
    scene.dock.items.truncate(MAX_ICONS);
    let mut left = MAX_CELLS;
    for part in scene.panels.iter_mut().flat_map(|panel| &mut panel.parts) {
        part.cells.truncate(left);
        left -= part.cells.len();
    }
    scene
}
