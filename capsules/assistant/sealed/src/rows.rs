//! The rows of the lists, built when Home asks for them. A list can have
//! thousands; only what is in view is ever made.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::Value;

use crate::app::{Assistant, View};
use crate::data::{self, words, Fields};
use crate::home::*;
use crate::lines::{self, said, Line, Part};
use crate::list::{key, Entry};
use crate::markdown::{self, Block, Piece};
use crate::screens::place_of;
use crate::sheet::{self, quiet, when};
use crate::workspace;

/// Room for what stands beside the text in a cell.
const TEXT: usize = MAX_CELL - 1_024;

/// A number for each list that goes up when something in it is another one.
#[derive(Debug, Default)]
pub struct Versions(HashMap<&'static str, (u64, u64)>);

impl Versions {
    pub fn of(&self, list: &str) -> u64 {
        self.0.get(list).map_or(1, |(_, version)| *version)
    }

    pub fn look(&mut self, list: &'static str, of: &impl Hash) {
        let mut hasher = DefaultHasher::new();
        of.hash(&mut hasher);
        let hash = hasher.finish();
        let seen = self.0.entry(list).or_insert((hash, 1));
        if seen.0 != hash {
            *seen = (hash, seen.1 + 1);
        }
    }
}

fn row(key: String, cells: Vec<Vec<Span>>) -> Row {
    Row {
        key,
        cells,
        enabled: true,
        ..Row::default()
    }
}

fn plain(text: &str) -> Vec<Span> {
    vec![Span::plain(data::plain(text))]
}

fn row_button(id: &str, label: &str, icon: &str) -> RowButton {
    RowButton {
        id: id.into(),
        label: label.into(),
        icon: Some(icon.into()),
    }
}

impl Assistant {
    /// Everything that the next screen counts on.
    pub fn refresh(&mut self) {
        self.drawn.set(false);
        let writes: Vec<&str> = self.lives.iter().map(|live| live.chat.as_str()).collect();
        self.list.refresh(&self.work.now, &writes);
        let all = self.lines_now();
        self.lines.take(all);
        let models: Vec<String> = self
            .models
            .writers()
            .map(|model| format!("{model:?}"))
            .collect();
        self.versions.look("models", &models);
        if self.view == View::Pictures {
            let made: Vec<String> = self.made().iter().map(|made| format!("{made:?}")).collect();
            self.versions.look("made", &made);
        }
    }

    fn total(&self, list: &str) -> usize {
        match list {
            "chats" => self.list.entries().len(),
            "messages" => self.lines.all.len(),
            "models" => self.models.writers().count(),
            "agents" => self.agents.all.len(),
            "made" => self.made().len(),
            _ => self.table(list).map_or(0, |(_, rows)| rows.len()),
        }
    }

    /// Brings the lines whose words changed since Home got them.
    pub async fn bring_stale(&mut self, home: &impl Home) {
        let stale = std::mem::take(&mut self.lines.stale);
        if self.view != View::Chat {
            // The page of the messages is not there; they come when it is.
            return;
        }
        let version = self.lines.version;
        let places = self.lines.all.iter().enumerate();
        let places = places.filter(|(_, line)| stale.contains(&line.serial));
        for (place, line) in places {
            let rows = vec![self.line_row(line)];
            // A list that left the screen just now needs no rows.
            let _ = home
                .put_rows(WINDOW, "messages", version, place as u32, rows)
                .await;
        }
    }

    /// The rows of a list from `first` on.
    pub fn some_rows(&self, list: &str, first: u32, count: u32) -> Vec<Row> {
        let end = (first as usize)
            .saturating_add(count as usize)
            .min(self.total(list));
        self.rows(list, first as usize, end)
    }

    fn rows(&self, list: &str, first: usize, end: usize) -> Vec<Row> {
        let range = first.min(end)..end;
        match list {
            "chats" => self.list.entries()[range]
                .iter()
                .filter_map(|entry| self.entry_row(entry))
                .collect(),
            "messages" => self.lines.all[range]
                .iter()
                .map(|line| self.line_row(line))
                .collect(),
            "models" => {
                let models = self.models.writers().skip(first).take(range.len());
                models
                    .map(|model| Row {
                        icon: Some(if model.ready { "check" } else { "clock" }.into()),
                        ..row(
                            key(&model.id),
                            vec![plain(&model.name), plain(&place_of(model))],
                        )
                    })
                    .collect()
            }
            "agents" => self.agents.all[range]
                .iter()
                .map(|agent| {
                    let mut buttons = vec![row_button("agent-task", "Task and documents", "edit")];
                    // Also when it is off: one that still runs can be ended.
                    if agent.state != "stopping" {
                        buttons.push(row_button("agent-stop", "Stop", "stop"));
                    }
                    let mut name = agent.name.clone();
                    if self
                        .agents
                        .all
                        .iter()
                        .any(|other| other.name == name && other.id != agent.id)
                    {
                        name.push_str(&format!(" · {}", agent.id));
                    }
                    Row {
                        icon: Some("person".into()),
                        buttons,
                        ..row(key(&agent.id), vec![plain(&name), plain(&agent.told())])
                    }
                })
                .collect(),
            "made" => self
                .made()
                .into_iter()
                .enumerate()
                .skip(first)
                .take(range.len())
                .map(|(place, made)| {
                    let mut buttons = Vec::new();
                    if made.resource.is_some() {
                        buttons.push(row_button("made-copy", "Copy its name", "copy"));
                    }
                    buttons.push(row_button("made-words", "Use these words again", "edit"));
                    Row {
                        picture_alt: sheet::note(&made.words),
                        picture: made.picture.map(Picture::Home),
                        icon: Some(if made.video { "video" } else { "picture" }.into()),
                        buttons,
                        ..row(
                            format!("made-{place}"),
                            vec![plain(&made.words), plain(&made.told)],
                        )
                    }
                })
                .collect(),
            _ => {
                let Some((columns, cells)) = self.table(list) else {
                    return Vec::new();
                };
                let rows = cells.iter().enumerate().skip(first).take(range.len());
                rows.map(|(place, cells)| {
                    let mut own: Vec<Vec<Span>> = cells
                        .iter()
                        .take(columns)
                        .map(|cell| {
                            sheet::spans(
                                &markdown::flat(&[Block::Paragraph(cell.clone())], 200, 8_000).0,
                            )
                        })
                        .collect();
                    own.resize(columns, Vec::new());
                    if markdown::letters(&cells[0]).trim().is_empty() {
                        own[0] = plain("–");
                    }
                    row(format!("r{place}"), own)
                })
                .collect()
            }
        }
    }

    /// A table in the message on the screen: its columns and rows.
    fn table(&self, list: &str) -> Option<(usize, Vec<Vec<markdown::Line>>)> {
        let place: usize = list.strip_prefix("table-")?.parse().ok()?;
        let View::Reading(serial) = self.view else {
            return None;
        };
        let (_, text) = said(self.message(serial)?.1);
        match markdown::blocks(&text).into_iter().nth(place)? {
            Block::Table { head, rows } => Some((head.len(), rows)),
            _ => None,
        }
    }

    fn entry_row(&self, entry: &Entry) -> Option<Row> {
        match *entry {
            Entry::Project { place, unfolded } => {
                let project = self.work.now.projects.get(place)?;
                Some(Row {
                    icon: Some("folder".into()),
                    unfolded: Some(unfolded),
                    buttons: vec![
                        row_button("project-rename", "Rename the project", "edit"),
                        row_button("project-remove", "Remove the project", "trash"),
                    ],
                    ..row(
                        format!("project:{}", key(&project.id)),
                        vec![plain(&project.title)],
                    )
                })
            }
            Entry::Chat { place, level } => {
                let chat = self.work.now.chats.get(place)?;
                let head = &chat.head;
                let mut about = Vec::new();
                let mut second = Vec::new();
                if head.updated > 0 {
                    second.push(when(in_ms(head.updated), MomentLook::Ago));
                }
                if head.makes_pictures {
                    about.push("Pictures".to_string());
                }
                if head.copy_of {
                    about.push("A copy".into());
                }
                about.extend(
                    head.tags
                        .iter()
                        .take(3)
                        .map(|tag| format!("#{}", data::cut(tag, 40))),
                );
                if !about.is_empty() {
                    let before = if second.is_empty() { "" } else { " · " };
                    second.extend(plain(&format!("{before}{}", about.join(" · "))));
                }
                let mut badges = Vec::new();
                if self.lives.iter().any(|live| live.chat == chat.id) {
                    badges.push(Badge {
                        label: "Writing".into(),
                        tone: Tone::Accent,
                    });
                }
                if head.recovered {
                    badges.push(Badge {
                        label: "Recovered".into(),
                        tone: Tone::Warning,
                    });
                }
                if head.archived {
                    badges.push(Badge {
                        label: "Put away".into(),
                        tone: Tone::Neutral,
                    });
                }
                let icon = match (head.pinned, head.makes_pictures) {
                    (true, _) => "pin",
                    (_, true) => "picture",
                    _ => "chat",
                };
                Some(Row {
                    icon: Some(icon.into()),
                    badges,
                    level,
                    ..row(key(&chat.id), vec![plain(&head.title), second])
                })
            }
        }
    }

    fn line_row(&self, line: &Line) -> Row {
        let live;
        let message: &Fields = match line.place.and_then(|_| self.message(line.serial)) {
            Some((_, message)) => message,
            None => {
                let text = self
                    .live()
                    .map(|live| live.text.as_str())
                    .unwrap_or_default();
                let (thought, text) = markdown::thoughts(text);
                live = Fields::from_iter([
                    ("role".to_string(), Value::from("agent")),
                    ("thinking".to_string(), thought.into()),
                    ("text".to_string(), text.into()),
                ]);
                &live
            }
        };
        let (thought, text) = said(message);
        if line.part == Part::Thought {
            return self.thought_row(line, &thought);
        }
        let role = words(message, "role");
        let own = role == "user";
        let mut has_code = false;
        let (mut cell, cut) = match role {
            "agent" => {
                let blocks = markdown::blocks(&text);
                has_code = codes(&blocks).count() == 1;
                let blocks = match self.width {
                    WindowWidth::Compact => markdown::for_phone(blocks),
                    _ => blocks,
                };
                let (line, short) = markdown::flat(&blocks, MAX_SPANS - 2, TEXT);
                (sheet::spans(&line), short)
            }
            _ => {
                let short = data::cut_bytes(&text, TEXT - 512);
                (
                    sheet::spans(&lines::as_written(short)),
                    text.len() > TEXT - 512,
                )
            }
        };
        if cut {
            cell.push(quiet("\n… There is more. Press Read for all of it."));
        }
        let got = message.get("modelGot").and_then(Value::as_object);
        let missing = data::number(got.and_then(|got| got.get("leftOut")));
        if missing > 0 {
            cell.push(quiet(format!(
                "\nEarlier messages left out: {}.",
                data::count(missing)
            )));
        }
        let parts = [
            (
                "From your earlier long texts the model",
                got.and_then(|got| got.get("earlier")?.as_object()),
            ),
            ("The model", got),
        ];
        for (who, got) in parts {
            let number = |key: &str| data::number(got.and_then(|got| got.get(key)));
            let (sent, of) = (number("sent"), number("of"));
            if of > 0 {
                let (sent, of) = (data::count(sent), data::count(of));
                cell.push(quiet(format!("\n{who} got {sent} of {of} letters.")));
            }
        }
        if cell.iter().all(|span| span.text.trim().is_empty()) {
            // Only files, or a record of another kind.
            cell = vec![quiet(if own {
                "Files without words"
            } else {
                "Nothing"
            })];
        }
        let who = match role {
            "user" => "You".to_string(),
            "agent" => "Assistant".into(),
            "" => "A note".into(),
            other => data::label(other, 60, "A note"),
        };
        let at = in_ms(data::number(message.get("createdAt")));
        let names = lines::attached(message);
        let mut badges: Vec<Badge> = names
            .iter()
            .take(if names.len() > 4 { 3 } else { 4 })
            .map(|name| Badge {
                label: name.clone(),
                tone: Tone::Neutral,
            })
            .collect();
        if names.len() > 4 {
            badges.push(Badge {
                label: format!("{} more", names.len() - 3),
                tone: Tone::Neutral,
            });
        }
        let mut buttons = vec![row_button("line-copy", "Copy", "copy")];
        if has_code {
            buttons.push(row_button("line-code", "Copy the code", "code"));
        }
        // They stand there also while an answer is written. Home asks for a row
        // once, and one without them would stay without them.
        let still = line.place.is_some();
        match role {
            "user" if still => {
                buttons.push(row_button("line-edit", "Change and ask again", "edit"))
            }
            "agent" if still => buttons.push(row_button("line-again", "Answer again", "refresh")),
            _ => {}
        }
        if still {
            buttons.push(row_button("line-read", "Read", "open"));
        }
        // Four fit beside a message. The page of the message has all of them.
        if still && buttons.len() < 4 {
            buttons.push(row_button("line-delete", "Delete", "trash"));
        }
        let mut third = vec![when(at, MomentLook::DayAndClock)];
        if let Some(effort) = effort(message) {
            let before = if at > 0 { " · " } else { "" };
            third.push(quiet(format!("{before}{effort}")));
        }
        Row {
            own,
            badges,
            buttons,
            ..row(line.key(), vec![cell, plain(&who), third])
        }
    }

    fn thought_row(&self, line: &Line, thought: &str) -> Row {
        let unfolded = self.lines.unfolded.contains(&line.serial);
        let text = match unfolded {
            true => lines::as_thought(thought, MAX_SPANS, TEXT),
            false => vec![Piece::quiet(lines::first_words(thought))],
        };
        let button = match unfolded {
            true => row_button("line-fold", "Show less", "up"),
            false => row_button("line-fold", "Show what it thought", "down"),
        };
        Row {
            unfolded: Some(unfolded),
            buttons: vec![button],
            ..row(
                line.key(),
                vec![sheet::spans(&text), plain("Thinking"), Vec::new()],
            )
        }
    }

    /// The code of an answer that has one piece of it.
    pub fn only_code(&self, serial: u32) -> Option<String> {
        let blocks = markdown::blocks(&self.whole_text(Part::Text, serial)?);
        let mut all = codes(&blocks);
        all.next()
            .filter(|_| all.next().is_none())
            .map(str::to_string)
    }

    /// The code of a block on the page of one message, and the ending its file
    /// gets.
    pub fn code(&self, place: usize) -> Option<(String, String)> {
        let View::Reading(serial) = self.view else {
            return None;
        };
        let (_, text) = said(self.message(serial)?.1);
        match markdown::blocks(&text).into_iter().nth(place)? {
            Block::Code { language, text } => {
                let ending: String = language
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect();
                let ending = match ending.to_lowercase().as_str() {
                    "" | "code" | "text" | "plaintext" => "txt".to_string(),
                    "rust" => "rs".into(),
                    "python" => "py".into(),
                    "javascript" => "js".into(),
                    "typescript" => "ts".into(),
                    "markdown" => "md".into(),
                    "bash" | "shell" | "zsh" => "sh".into(),
                    other => data::cut(other, 10).to_string(),
                };
                Some((text, ending))
            }
            _ => None,
        }
    }

    pub fn empty_open(&self) -> bool {
        self.open
            .as_ref()
            .is_none_or(|open| workspace::messages(&open.fields).is_empty())
    }
}

fn codes(blocks: &[Block]) -> impl Iterator<Item = &str> {
    blocks.iter().filter_map(|block| match block {
        Block::Code { text, .. } => Some(text.as_str()),
        _ => None,
    })
}

/// How long an answer took, and about how much the model wrote.
fn effort(message: &Fields) -> Option<String> {
    let turn = message.get("turn").and_then(Value::as_object)?;
    if words(message, "role") != "agent" {
        return None;
    }
    let at = |key: &str| data::number(turn.get(key));
    let took = at("completedAt").checked_sub(at("startedAt"))?;
    // Without a start, or after the clock was set anew, nobody knows.
    let sure = at("startedAt") > 0 && took < 24 * 3_600_000;
    let (thought, text) = said(message);
    let wrote = crate::context::tokens(&thought) + crate::context::tokens(&text);
    let time = match took {
        0..10_000 => format!("{}.{} s", took / 1_000, took % 1_000 / 100),
        10_000..60_000 => format!("{} s", took / 1_000),
        _ => format!("{} min {} s", took / 60_000, took % 60_000 / 1_000),
    };
    (sure && wrote > 0).then(|| format!("{time} · about {} tokens", data::count(wrote)))
}

/// Older records count in seconds.
fn in_ms(at: u64) -> u64 {
    if at == 0 {
        0
    } else {
        crate::waiting::in_ms(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_goes_up_only_when_the_list_is_another_one() {
        let mut versions = Versions::default();
        assert_eq!(versions.of("models"), 1);
        versions.look("models", &["a"]);
        versions.look("models", &["a"]);
        assert_eq!(versions.of("models"), 1);
        versions.look("models", &["b"]);
        versions.look("made", &1);
        assert_eq!((versions.of("models"), versions.of("made")), (2, 1));
    }
}
