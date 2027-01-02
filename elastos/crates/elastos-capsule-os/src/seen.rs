//! What an app holds, and for which screen an input was made. The program that
//! `export_app!` and `export_screen_app!` make has one of each; both can be
//! tried without a Home.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

use elastos_frame_rules::v3::{
    edited, follow_if_fits, follow_shown, still_has_its_controls, Edit, Element, Event as Did,
    Meant,
};

use crate::ui::{Block, Choice, Document};
use crate::Event;

/// The handles of an app, each under a word that the app keeps. The word is
/// good for the functions of this library and for nothing else: Home gave out
/// the handle, and only that lets anybody do something.
pub struct Rights<Handle> {
    all: BTreeMap<u64, Rc<Handle>>,
}

impl<Handle> Default for Rights<Handle> {
    fn default() -> Self {
        let all = BTreeMap::new();
        Self { all }
    }
}

impl<Handle> Clone for Rights<Handle> {
    fn clone(&self) -> Self {
        let all = self.all.clone();
        Self { all }
    }
}

impl<Handle> Rights<Handle> {
    /// Keeps a handle under its key. The answer is the word for it.
    pub fn keep(&mut self, key: u64, handle: Handle) -> String {
        self.all.insert(key, Rc::new(handle));
        Self::word(key)
    }

    pub fn word(key: u64) -> String {
        format!("right-{key}")
    }

    /// None when the app never had it, or when it is over.
    pub fn get(&self, word: &str) -> Option<Rc<Handle>> {
        let key = word.strip_prefix("right-")?.parse().ok()?;
        self.all.get(&key).cloned()
    }

    /// For a word that [`Rights::get`] knew just now.
    pub fn held(&self, word: &str) -> &Handle {
        let key = word.strip_prefix("right-").and_then(|key| key.parse().ok());
        key.and_then(|key: u64| self.all.get(&key))
            .expect("looked up before")
    }

    /// The right is over, and the handle goes.
    pub fn end(&mut self, key: u64) -> String {
        self.all.remove(&key);
        Self::word(key)
    }
}

/// The people of an app, each under the word of the conversation with them.
pub struct People<Handle> {
    all: BTreeMap<String, Rc<Handle>>,
}

impl<Handle> Default for People<Handle> {
    fn default() -> Self {
        let all = BTreeMap::new();
        Self { all }
    }
}

impl<Handle> People<Handle> {
    pub fn keep(&mut self, conversation: String, handle: Handle) {
        self.all.insert(conversation, Rc::new(handle));
    }

    pub fn get(&self, conversation: &str) -> Option<Rc<Handle>> {
        self.all.get(conversation).cloned()
    }
}

/// Why a call or a screen names a right that the app does not have.
pub const NOT_HELD: &str = "the app does not hold this right, or it is over";

/// The small screen of an app, as the person may have it in front of them.
#[derive(Default)]
pub struct SmallSeen {
    screen: Document,
    /// The revision since which the whole screen says the same.
    since: u64,
    /// The same for each field, switch and choice by itself.
    fields: HashMap<String, (Block, u64)>,
    late: Vec<Event>,
}

/// A field, a switch or a choice without what the person sets in it.
fn field(block: &Block) -> Option<(&str, Block)> {
    let mut plain = block.clone();
    match &mut plain {
        Block::Composer(_) => {}
        Block::Choice { state, .. } => match state {
            Choice::Toggle(on) => *on = false,
            Choice::Select { selected, .. } => selected.clear(),
        },
        _ => return None,
    }
    let (Block::Composer(control) | Block::Choice { control, .. }) = block else {
        return None;
    };
    Some((&control.0, plain))
}

pub(crate) fn every(blocks: &[Block]) -> impl Iterator<Item = &Block> {
    blocks.iter().flat_map(|block| {
        let inside = match block {
            Block::List { items, .. } => items.as_slice(),
            _ => &[],
        };
        let inside = inside.iter().filter_map(|item| match item {
            crate::Item::Blocks(blocks) => Some(blocks),
            crate::Item::Spans(_) => None,
        });
        std::iter::once(block).chain(inside.flatten())
    })
}

impl SmallSeen {
    /// Home took this screen and called it `revision`.
    pub fn shown(&mut self, screen: &Document, revision: u64) {
        if *screen != self.screen {
            self.since = revision;
        }
        let mut before = std::mem::take(&mut self.fields);
        for (action, now) in every(screen.blocks()).filter_map(field) {
            let known = before.remove(action).filter(|(known, _)| *known == now);
            let since = known.map_or(revision, |(_, since)| since);
            self.fields.insert(action.to_owned(), (now, since));
        }
        self.screen = screen.clone();
    }

    /// The input, if it was meant for what stands there now. What was written
    /// or chosen belongs to its own field; a press belongs to all that the
    /// person read around it. Any other input waits for [`SmallSeen::late`].
    pub fn fits(&mut self, revision: u64, event: Event) -> Option<Event> {
        let field = match &event {
            Event::TextSubmitted { action, .. }
            | Event::ToggleChanged { action, .. }
            | Event::SelectChanged { action, .. } => self.fields.get(action),
            _ => None,
        };
        if field.map_or(self.since, |(_, since)| *since) <= revision {
            return Some(event);
        }
        self.late.push(event);
        None
    }

    /// The inputs that came too late, once.
    pub fn late(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.late)
    }
}

/// The windows of an app with the larger screen, and the events that wait.
#[derive(Default)]
pub struct Seen {
    windows: BTreeMap<u32, (Vec<Element>, Meant)>,
    waiting: VecDeque<(u64, Did)>,
    replaced: BTreeSet<u32>,
    late: Vec<Did>,
}

impl Seen {
    /// Home took this screen and called it `revision`.
    pub fn presented(&mut self, window: u32, elements: &[Element], revision: u64) {
        // Home has already delivered this poll. A whole screen overwrites
        // the controls that still wait here for the app.
        if self.waiting.iter().any(|(_, event)| event.window == window) {
            self.replaced.insert(window);
        }
        self.renew(window, elements, revision);
    }

    fn renew(&mut self, window: u32, elements: &[Element], revision: u64) {
        let (shown, meant) = self.windows.entry(window).or_default();
        meant.renew(shown, elements, revision);
        *shown = elements.to_vec();
    }

    pub fn changed(&mut self, window: u32, edits: Vec<Edit>, revision: u64) {
        let shown = self.windows.get(&window);
        let shown = shown.map_or(Vec::new(), |(shown, _)| shown.clone());
        // Home took them, so they fit.
        if let Ok(elements) = edited(shown, edits) {
            self.renew(window, &elements, revision);
        }
    }

    /// Home's answer to the question for events.
    pub fn heard(&mut self, events: Vec<(u64, Did)>) {
        self.replaced.clear();
        // Home applied the whole poll before the app could answer any of it.
        // In particular, a later draw cannot give an earlier input more room.
        for (seen, event) in &events {
            if let Some((shown, meant)) = self.windows.get_mut(&event.window) {
                if still_has_its_controls(shown, &event.what)
                    && meant.fits(shown, &event.what, *seen)
                {
                    follow_if_fits(shown, &event.what);
                }
            }
        }
        self.waiting.extend(events);
    }

    /// Successful changes and whole screens have already updated this copy.
    /// Leave inputs for other controls alone until their turn.
    pub fn follow(&self, event: &Did, elements: &mut Vec<Element>) {
        if let Some((shown, _)) = self.windows.get(&event.window) {
            let waiting = self
                .waiting
                .iter()
                .filter_map(|(_, next)| (next.window == event.window).then_some(&next.what));
            follow_shown(elements, shown, &event.what, waiting);
        }
    }

    pub fn replaced(&self, window: u32) -> bool {
        self.replaced.contains(&window)
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The next events for the app. Before an input that was made on some
    /// screen, the app shows what came of the events before it: only then is it
    /// known whether that input still means the same.
    pub fn take(&mut self) -> Vec<Did> {
        let mut taken = Vec::new();
        while let Some((seen, event)) = self.waiting.front() {
            let shown = self.windows.get(&event.window);
            // Nothing on the screen is asked about with revision 0 for these.
            let is_about =
                shown.is_some_and(|(elements, meant)| !meant.fits(elements, &event.what, 0));
            if is_about && !taken.is_empty() {
                break;
            }
            let fits =
                shown.is_none_or(|(elements, meant)| meant.fits(elements, &event.what, *seen));
            let (_, event) = self.waiting.pop_front().expect("it was there");
            match fits {
                true => taken.push(event),
                false => self.late.push(event),
            }
        }
        taken
    }

    /// The inputs that came too late, once.
    pub fn late(&mut self) -> Vec<Did> {
        std::mem::take(&mut self.late)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Control;
    use crate::v3::words::{Body, Button, Look, ShownOn};
    use crate::v3::Happening;

    fn page(name: &str, words: &str) -> Document {
        let mut page = Document::new();
        page.paragraph(words).unwrap();
        page.button("yes", "Yes").unwrap();
        page.text_field("note", name).unwrap();
        let control = Control::new("loud", "Loud");
        let state = Choice::Toggle(words.len() > 6);
        page.push(Block::Choice { control, state }).unwrap();
        page
    }

    #[test]
    fn a_press_belongs_to_all_that_the_person_read() {
        let mut seen = SmallSeen::default();
        let yes = || Event::Pressed("yes".into());
        seen.shown(&page("Note", "Delete A?"), 5);
        assert_eq!(seen.fits(5, yes()), Some(yes()));
        // The same screen, shown again.
        seen.shown(&page("Note", "Delete A?"), 6);
        assert_eq!(seen.fits(5, yes()), Some(yes()));
        seen.shown(&page("Note", "Delete B?"), 7);
        assert_eq!(seen.fits(6, yes()), None);
        assert_eq!(seen.late(), [yes()]);
        assert_eq!(seen.late(), []);
        assert_eq!(seen.fits(7, yes()), Some(yes()));
    }

    #[test]
    fn what_was_written_belongs_to_its_field() {
        let mut seen = SmallSeen::default();
        let wrote = || Event::text_submitted("note".into(), "hello".into());
        let action = || "loud".to_string();
        let loud = || Event::ToggleChanged {
            action: action(),
            on: true,
        };
        seen.shown(&page("Note", "one"), 1);
        seen.shown(&page("Note", "one more"), 2);
        assert_eq!(seen.fits(1, wrote()), Some(wrote()));
        assert_eq!(seen.fits(1, loud()), Some(loud()));
        seen.shown(&page("Note to Bob", "one more"), 3);
        assert_eq!(seen.fits(2, wrote()), None);
        assert_eq!(seen.late(), [wrote()], "the app still gets the words");
    }

    #[test]
    fn a_handle_goes_when_its_right_is_over() {
        let mut held = Rights::default();
        let word = held.keep(7, "handle");
        assert_eq!(held.get(&word).as_deref(), Some(&"handle"));
        assert!(held.get("handle").is_none() && held.get("right-8").is_none());
        assert_eq!(held.end(7), word);
        assert!(held.get(&word).is_none());
    }

    fn button(label: &str) -> Vec<Element> {
        let button = Button {
            label: label.into(),
            icon: None,
            look: Look::Plain,
            enabled: true,
            menu: None,
            copies: None,
            badge: None,
        };
        vec![Element {
            id: "go".into(),
            parent: None,
            shown_on: ShownOn::EveryWidth,
            body: Body::Button(button),
        }]
    }

    fn did(what: Happening) -> Did {
        let (window, press) = (0, None);
        Did {
            window,
            press,
            what,
        }
    }

    #[test]
    fn a_whole_screen_replaces_only_its_own_waiting_input_in_this_poll() {
        let mut seen = Seen::default();
        let page = button("Next");
        let press = did(Happening::Pressed("go".into()));
        let other = Did {
            window: 1,
            ..press.clone()
        };
        seen.presented(0, &page, 1);
        seen.presented(1, &page, 1);
        seen.heard(vec![(1, press.clone()), (1, other.clone())]);
        seen.changed(1, vec![Edit::Put(page[0].clone())], 2);
        seen.presented(0, &page, 3);
        assert_eq!(seen.take(), std::slice::from_ref(&press));
        assert!(seen.replaced(0));
        assert_eq!(seen.take(), [other]);
        assert!(!seen.replaced(1));
        seen.heard(vec![(3, press.clone())]);
        assert_eq!(seen.take(), [press]);
        assert!(!seen.replaced(0));
    }

    /// Two presses come in one answer of Home. The first changes the screen, so
    /// the second one has lost its button.
    #[test]
    fn a_press_after_another_waits_until_the_app_has_shown_what_came_of_it() {
        let mut seen = Seen::default();
        let press = || did(Happening::Pressed("go".into()));
        let news = || did(Happening::ServiceChanged("inbox".into()));
        seen.presented(0, &button("Next"), 4);
        seen.heard(vec![(4, press()), (4, news()), (4, press()), (4, news())]);
        assert_eq!(seen.take(), [press(), news()]);
        seen.changed(0, vec![Edit::Put(button("Delete").remove(0))], 5);
        assert_eq!(seen.take(), [news()], "the press has lost its button");
        assert_eq!(seen.late(), [press()]);
        seen.heard(vec![(5, press())]);
        assert_eq!(seen.take(), [press()]);
        assert!(seen.is_empty() && seen.take().is_empty());
    }
}
