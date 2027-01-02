//! The lines of the open conversation: each message, before an answer what the
//! model thought, and at the end the answer that is being written.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::app::Assistant;
use crate::data::{self, words, Fields};
use crate::markdown::{self, Piece};
use crate::turn::Live;
use crate::workspace::{self, message_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Thought,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub part: Part,
    pub serial: u32,
    /// Its place in the conversation; none for the answer under way.
    pub place: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Lines {
    pub version: u64,
    pub all: Vec<Line>,
    /// Thoughts that a person unfolded.
    pub unfolded: HashSet<u32>,
    /// Lines whose words changed since Home got them.
    pub stale: HashSet<u32>,
    /// Which messages have a thought. Thousands of them are not read again
    /// each time a person writes a letter.
    thoughts: HashMap<u32, bool>,
    /// The line that this version brings into view.
    pub show: Option<u32>,
    new: bool,
    to_end: bool,
}

impl Line {
    pub fn key(&self) -> String {
        let part = match self.part {
            Part::Thought => 't',
            Part::Text => 'm',
        };
        format!("{part}{}", self.serial)
    }
}

/// The serial in a key such as `m12`.
pub fn serial_of(key: &str) -> Option<(Part, u32)> {
    let part = match key.as_bytes().first()? {
        b't' => Part::Thought,
        b'm' => Part::Text,
        _ => return None,
    };
    Some((part, key[1..].parse().ok()?))
}

impl Lines {
    /// The words of this message are other ones now.
    pub fn changed(&mut self, serial: u32) {
        self.thoughts.remove(&serial);
        self.stale.insert(serial);
    }

    pub fn all_new(&mut self) {
        self.new = true;
    }

    /// The same conversation as another window left it. The person stays where
    /// they read.
    pub fn read_anew(&mut self) {
        self.thoughts.clear();
        self.new = true;
    }

    /// A new list that begins at its end, where the newest words are.
    pub fn begin_at_end(&mut self) {
        self.new = true;
        self.to_end = true;
    }

    /// Takes the lines of now. More at the end is the same list; anything else
    /// is a new one.
    pub fn take(&mut self, all: Vec<Line>) {
        let grew = all.len() >= self.all.len() && all[..self.all.len()] == self.all[..];
        if std::mem::take(&mut self.new) || !grew {
            self.version += 1;
            self.stale.clear();
            let last = (all.len() as u32).checked_sub(1);
            self.show = last.filter(|_| std::mem::take(&mut self.to_end));
        }
        self.all = all;
    }
}

/// What a message says and what was thought before it.
pub fn said(message: &Fields) -> (String, String) {
    let text = message_text(message);
    let thinking = words(message, "thinking");
    if words(message, "role") != "agent" || !thinking.is_empty() {
        return (thinking.to_string(), text.to_string());
    }
    // Older versions kept the marks of the thoughts in the answer.
    match text.contains('<') {
        true => markdown::thoughts(text),
        false => (String::new(), text.to_string()),
    }
}

impl Assistant {
    pub fn live(&self) -> Option<&Live> {
        let open = self.open_id();
        self.lives
            .iter()
            .find(|live| live.chat == open && live.words)
    }

    /// The lines as they are now.
    pub fn lines_now(&mut self) -> Vec<Line> {
        let shows = self.shows_thoughts();
        let live = self.live().map(|live| {
            let (thought, text) = markdown::thoughts(&live.text);
            (live.serial, shows && !thought.is_empty(), !text.is_empty())
        });
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let messages = workspace::messages(&open.fields);
        let thoughts = &mut self.lines.thoughts;
        let mut all = Vec::with_capacity(messages.len() + 2);
        for (place, (message, serial)) in std::iter::zip(messages, &open.serials).enumerate() {
            let Some(message) = message.as_object() else {
                continue;
            };
            let last = place + 1 == messages.len();
            let gives_way = last && data::yes(message, "partial");
            if live.is_some() && (gives_way || data::yes(message, "replaced")) {
                // The whole answer is on its way again, or a new one is.
                continue;
            }
            let (serial, place) = (*serial, Some(place));
            if shows
                && *thoughts
                    .entry(serial)
                    .or_insert_with(|| has_thought(message))
            {
                all.push(Line {
                    part: Part::Thought,
                    serial,
                    place,
                });
            }
            all.push(Line {
                part: Part::Text,
                serial,
                place,
            });
        }
        if let Some((serial, thought, text)) = live {
            let parts = [(thought, Part::Thought), (text, Part::Text)];
            let there = parts.into_iter().filter(|(there, _)| *there);
            all.extend(there.map(|(_, part)| Line {
                part,
                serial,
                place: None,
            }));
        }
        all
    }

    /// The message with this serial in the open conversation.
    pub fn message(&self, serial: u32) -> Option<(usize, &Fields)> {
        let open = self.open.as_ref()?;
        let place = open.serials.iter().position(|own| *own == serial)?;
        let message = workspace::messages(&open.fields).get(place)?.as_object()?;
        Some((place, message))
    }

    /// The whole text of a line, for a copy.
    pub fn whole_text(&self, part: Part, serial: u32) -> Option<String> {
        let (thought, text) = match self.live().filter(|live| live.serial == serial) {
            Some(live) => markdown::thoughts(&live.text),
            None => said(self.message(serial)?.1),
        };
        Some(match part {
            Part::Thought => thought,
            Part::Text => text,
        })
    }
}

fn has_thought(message: &Fields) -> bool {
    if words(message, "role") != "agent" {
        return false;
    }
    if !words(message, "thinking").trim().is_empty() {
        return true;
    }
    let text = message_text(message);
    text.contains('<') && !markdown::thoughts(text).0.is_empty()
}

/// The names of what a person attached.
pub fn attached(message: &Fields) -> Vec<String> {
    let parts = message.get("parts").and_then(Value::as_array);
    let parts = parts
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(Value::as_object);
    let named = parts
        .filter(|part| words(part, "kind") != "text")
        .map(|part| {
            let name = [words(part, "title"), words(part, "name")];
            let name = name
                .into_iter()
                .find(|name| !name.is_empty())
                .unwrap_or_default();
            data::label(name, 60, "Attachment")
        });
    named.collect()
}

/// The first words of a thought, for a line that is folded.
pub fn first_words(thought: &str) -> String {
    let line = thought.lines().rev().find_map(|line| {
        let line = line.trim();
        let title = line
            .strip_prefix('#')
            .map(|rest| rest.trim_start_matches('#').trim());
        let strong = || Some(line.strip_prefix("**")?.split("**").next()?.trim());
        title.or_else(strong).filter(|title| !title.is_empty())
    });
    data::label(line.unwrap_or(thought), 120, "Thinking")
}

/// What a model thought, quieter than what it says.
pub fn as_thought(thought: &str, spans: usize, bytes: usize) -> Vec<Piece> {
    let (mut line, _) = markdown::flat(&markdown::blocks(thought), spans, bytes);
    for piece in &mut line {
        piece.look.quiet = true;
    }
    line
}

/// The words of a person, with nothing in them read as a sign.
pub fn as_written(text: &str) -> Vec<Piece> {
    vec![Piece::plain(data::plain(text))]
}
