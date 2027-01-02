//! Rooms beside their messages, and a long text that two write in.

use elastos_capsule_os::v3::{text_in, Answer, Event, Happening, Home, Mark, Row, Screen, Tone};

/// A word that the kit marks while the person writes.
const TASK: &str = "TODO";
const START: &str = "Write here. TODO marks what is left.\n";

struct Room {
    name: &'static str,
    /// Who wrote it, and what.
    messages: Vec<(String, String)>,
    unread: bool,
}

pub struct Notes {
    rooms: Vec<Room>,
    /// The room that a phone shows in front.
    open: Option<usize>,
    version: u64,
    /// What the kit has of the text, and its revision at Home.
    text: Option<(u64, String)>,
}

impl Default for Notes {
    fn default() -> Self {
        let room = |name, unread, words: &str| Room {
            name,
            messages: vec![(name.into(), words.into())],
            unread,
        };
        Self {
            rooms: vec![
                room("Ann", true, "Have you seen the new screen?"),
                room("Ben", true, "Lunch at noon."),
                room("Cleo", false, "The files are in your Library."),
            ],
            open: None,
            version: 1,
            text: None,
        }
    }
}

impl Notes {
    pub fn unread(&self) -> usize {
        self.rooms.iter().filter(|room| room.unread).count()
    }

    pub fn screen(&self, page: &mut Screen) {
        let open = self.open.unwrap_or(0);
        let room = &self.rooms[open];
        let chosen = self.open.map(|open| format!("room-{open}"));
        page.split(
            "rooms-split",
            ("Rooms", room.name),
            self.open.is_some(),
            |page| {
                page.list("rooms", "Rooms", self.version, self.rooms.len())
                    .choose_one(chosen.as_deref())
                    .opens();
            },
            |page| {
                let count = room.messages.len();
                page.messages("messages", room.name, self.version, count)
                    .show(count.checked_sub(1).map(|last| last as u32));
                page.form("say", "A message", "Send", |page| {
                    page.field("message", "Message").lines().required();
                });
            },
        );
        page.editor("text", "Notes").wraps(true);
        let left = self
            .text
            .as_ref()
            .map(|(_, text)| text.matches(TASK).count());
        page.caption("left", &format!("{} left to do", left.unwrap_or(0)));
    }

    pub fn rows(&self, list: &str, first: u32, count: u32) -> Vec<Row> {
        let part = |place: &usize| *place >= first as usize;
        if list == "rooms" {
            let rooms = self.rooms.iter().enumerate().filter(|(at, _)| part(at));
            let rows = rooms.map(|(at, room)| {
                let last = room.messages.last().map_or("", |(_, words)| words);
                let row = Row::new(format!("room-{at}"), room.name)
                    .cell(last)
                    .icon("person");
                match room.unread {
                    true => row.badge("new", Tone::Accent),
                    false => row,
                }
            });
            return rows.take(count as usize).collect();
        }
        let room = &self.rooms[self.open.unwrap_or(0)];
        let messages = room.messages.iter().enumerate().filter(|(at, _)| part(at));
        let rows = messages.map(|(at, (who, words))| {
            Row::new(format!("message-{at}"), words.as_str())
                .cell(who.as_str())
                .mine(who == "You")
        });
        rows.take(count as usize).collect()
    }

    pub async fn on_event<H: Home>(&mut self, event: &Event, home: &mut H) -> Answer {
        if let Some(key) = event.row_opened("rooms") {
            let place = key.strip_prefix("room-").and_then(|at| at.parse().ok());
            self.open = place.filter(|at: &usize| *at < self.rooms.len());
            if let Some(open) = self.open {
                self.rooms[open].unread = false;
            }
            self.version += 1;
        }
        if event.left("rooms-split") {
            self.open = None;
        }
        if let Some(values) = event.sent("say") {
            let words = text_in(values, "message").unwrap_or_default().trim();
            if !words.is_empty() {
                let room = &mut self.rooms[self.open.unwrap_or(0)];
                room.messages.push(("You".into(), words.into()));
                self.version += 1;
            }
        }
        // The text is there once its tab was shown for the first time.
        let shown = matches!(event.what(), Some(Happening::Edited(id, _)) if id == "text");
        if shown || self.text.is_none() {
            self.look_at_text(home).await?;
        }
        Ok(())
    }

    /// Reads what the person wrote and marks each task in it.
    async fn look_at_text<H: Home>(&mut self, home: &mut H) -> Answer {
        let (mut seen, mut text) = home.read_text(0, "text").await?;
        if self.text.is_none() && text.is_empty() {
            seen = home.set_text(0, "text", seen, 0, START).await?;
            text = START.into();
        }
        let marks = text.match_indices(TASK).map(|(from, word)| Mark {
            from: from as u32,
            to: (from + word.len()) as u32,
            tone: Tone::Warning,
        });
        // The person may have gone on writing: the next event brings it.
        let marked = home.mark_text(0, "text", seen, marks.collect()).await;
        self.text = Some((seen, text));
        match marked {
            Err(why) if why.why == elastos_capsule_os::v3::Why::Conflict => Ok(()),
            marked => marked,
        }
    }
}
