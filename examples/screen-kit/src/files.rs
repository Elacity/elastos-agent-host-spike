//! A long list as a table and as tiles, and files that come in and go out.

use elastos_capsule_os::v3::{
    Answer, ColumnWidth, Dropped, Ending, Event, FileRef, Happening, Home, Row, Screen, Target,
    Tone,
};

/// So many rows that no screen could hold them.
const TOTAL: u32 = 5_000;
/// A file that is read to be shown.
const MOST: usize = 256 * 1024;

pub struct Files {
    /// Another one whenever the rows or their order change.
    version: u64,
    /// The numbers of the rows, in the order they stand.
    order: Vec<u32>,
    by_size: bool,
    down: bool,
    tiles: bool,
    chosen: Vec<String>,
    /// The file that is shown, and what is in it.
    shown: Option<(FileRef, String)>,
    /// The save that is under way: how far, and its number.
    save: Option<(u64, u64)>,
    number: Option<u64>,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            version: 1,
            order: (0..TOTAL).collect(),
            by_size: false,
            down: false,
            tiles: false,
            chosen: Vec::new(),
            shown: None,
            save: None,
            number: None,
        }
    }
}

/// Every row has a size that looks picked by chance and stays the same.
fn size_of(number: u32) -> u32 {
    number.wrapping_mul(2_654_435_761) % 9_000 + 1
}

impl Files {
    pub fn screen(&self, page: &mut Screen) {
        page.toolbar("file-tools", "File tools", |page| {
            page.choice("look", "Show as")
                .segments()
                .option("table", "Table")
                .option("tiles", "Tiles")
                .chosen(if self.tiles { "tiles" } else { "table" });
            page.button("save-list", "Save the chosen names")
                .icon("save")
                .enabled(!self.chosen.is_empty());
            page.button("download-list", "To this device")
                .icon("download")
                .enabled(!self.chosen.is_empty());
        });
        page.menu("row-menu", "Row")
            .icon_item("first", "Move to the top", "up")
            .danger_item("drop-row", "Take out", "trash");
        let total = self.order.len();
        if self.tiles {
            page.tiles("tiles", "Pieces", self.version, total)
                .choose_many(&self.chosen)
                .opens()
                .drags()
                .menu("row-menu")
                .empty("Nothing is left.");
        } else {
            page.table("table", "Pieces", self.version, total)
                .column("name", "Name", ColumnWidth::Wide)
                .sorts()
                .on_phone()
                .column("size", "Size", ColumnWidth::Narrow)
                .sorts()
                .at_end()
                .sorted(if self.by_size { "size" } else { "name" }, self.down)
                .choose_many(&self.chosen)
                .opens()
                .drags()
                .menu("row-menu")
                .empty("Nothing is left.");
        }
        page.card("bin", |page| {
            page.caption(
                "bin-text",
                "Drop rows here to take them out, or a text file to read it.",
            );
        })
        .label("Bin")
        .accepts_rows()
        .accepts_files();
        page.file_button("open", "Read a text file")
            .icon("open")
            .accepts("text/*")
            .accepts(".md")
            .may_change();
        if let Some((file, text)) = &self.shown {
            page.section("shown", &file.name, |page| {
                page.code("shown-text", text);
                page.button("shout", "Save it in capitals")
                    .icon("save")
                    .enabled(file.may_change);
            });
        }
        if let Some((done, of)) = self.save {
            page.progress("saving", "Saving", done, of);
        }
    }

    pub fn rows(&self, first: u32, count: u32) -> Vec<Row> {
        let rows = self.order.iter().skip(first as usize).take(count as usize);
        rows.map(|number| {
            let row = Row::new(format!("r{number}"), format!("Piece {}", number + 1))
                .cell(format!("{} KB", size_of(*number)))
                .icon("file");
            let row = match number % 50 {
                0 => row.badge("New", Tone::Accent),
                _ => row,
            };
            row.button("look-at", "Look at it", Some("eye"))
        })
        .collect()
    }

    fn take_out(&mut self, keys: &[String]) -> String {
        let before = self.order.len();
        self.order
            .retain(|number| !keys.contains(&format!("r{number}")));
        self.chosen.retain(|key| !keys.contains(key));
        self.version += 1;
        format!("{} taken out.", before - self.order.len())
    }

    /// What the app should say about it, if anything.
    pub async fn on_event<H: Home>(
        &mut self,
        event: &Event,
        home: &mut H,
    ) -> Answer<Option<String>> {
        for list in ["table", "tiles"] {
            if let Some(keys) = event.rows_chosen(list) {
                self.chosen = keys.to_vec();
                return Ok(None);
            }
            if let Some(key) = event.row_opened(list) {
                return Ok(Some(format!("You opened {key}.")));
            }
            if let Some((item, key)) = event.row_pressed(list) {
                let key = key.to_owned();
                return Ok(Some(match item {
                    "drop-row" => self.take_out(&[key]),
                    "first" => {
                        let place = self.order.iter().position(|it| format!("r{it}") == key);
                        let number = self.order.remove(place.unwrap_or(0));
                        self.order.insert(0, number);
                        self.version += 1;
                        format!("{key} stands at the top.")
                    }
                    _ => format!("{key} looks fine."),
                }));
            }
        }
        if let Some([look]) = event.chosen("look") {
            self.tiles = look == "tiles";
        }
        match event.what() {
            Some(Happening::Sorted(_, column, down)) => {
                (self.by_size, self.down) = (column == "size", *down);
                match self.by_size {
                    true => self.order.sort_by_key(|number| size_of(*number)),
                    false => self.order.sort_unstable(),
                }
                if self.down {
                    self.order.reverse();
                }
                self.version += 1;
                return Ok(None);
            }
            Some(Happening::DroppedOn(_, _, Dropped::Rows(_, keys))) => {
                return Ok(Some(self.take_out(keys)));
            }
            Some(Happening::FilesRefused(_, why)) => return Ok(Some(why.clone())),
            _ => {}
        }
        for place in ["open", "bin"] {
            if let Some([file, ..]) = event.files(place) {
                let bytes = home.read_file(&file.grant, MOST).await?;
                let text = String::from_utf8_lossy(&bytes);
                let start: String = text.chars().take(2_000).collect();
                self.shown = Some((file.clone(), start));
                return Ok(Some(format!("{} has {} bytes.", file.name, file.size)));
            }
        }
        match event.pressed() {
            Some(target @ ("save-list" | "download-list")) => {
                let target = match target {
                    "save-list" => Target::Library,
                    _ => Target::Device,
                };
                let list = self.chosen.join("\n") + "\n";
                let press = event.press();
                let save = home
                    .save(press, "pieces.txt", "text/plain", target, list.as_bytes())
                    .await?;
                self.save = Some((0, list.len() as u64));
                self.number = Some(save);
            }
            Some("shout") => {
                let Some((file, _)) = &self.shown else {
                    return Ok(None);
                };
                let bytes = home.read_file(&file.grant, MOST).await?;
                let loud = String::from_utf8_lossy(&bytes).to_uppercase();
                let over = Target::Over(file.grant.clone());
                let (name, kind) = (&file.name, &file.media_type);
                let save = home.save(None, name, kind, over, loud.as_bytes()).await?;
                self.save = Some((0, loud.len() as u64));
                self.number = Some(save);
            }
            _ => {}
        }
        let Some(save) = self.number else {
            return Ok(None);
        };
        if let (Some((done, _)), Some((_, of))) = (event.moved(save), self.save) {
            self.save = Some((done, of));
        }
        let Some(ending) = event.ended(save) else {
            return Ok(None);
        };
        (self.save, self.number) = (None, None);
        Ok(Some(match ending {
            Ending::Done(_) => "It is saved.".into(),
            Ending::Cancelled => "It was not saved.".into(),
            Ending::Failed(why) => why.said.clone(),
        }))
    }
}

/// A text in a JSON object.
pub fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' | '\\' => out.extend(['\\', letter]),
            '\n' => out.push_str("\\n"),
            letter if letter.is_control() => out.push_str(&format!("\\u{:04x}", letter as u32)),
            letter => out.push(letter),
        }
    }
    out + "\""
}

/// The first text of this name in a JSON answer, if it has no escapes. An app
/// that reads more of an answer takes a JSON library.
pub fn first_text<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = json.split_once(&format!("\"{name}\":\""))?;
    let (text, _) = rest.split_once('"')?;
    (!text.contains('\\')).then_some(text)
}
