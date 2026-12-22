//! An app that is handed one file and shows it, as text or as a picture.
//!
//! To try it, run `elastos capsule init files-demo`, copy this file over
//! `files-demo/src/lib.rs`, and name in `capsule.json` the folders that the app
//! may be given files from:
//!
//! ```text
//! "asks": [{ "resource": "localhost://Users/self/Documents/*", "actions": ["read"] }]
//! ```
//!
//! The person chooses the file in Home. The app gets a random name for it and
//! reads it with that name. It never learns what the file is called or where it
//! is kept. The right to read ends when it is revoked, when the app stops, when
//! the app has been handed 32 newer files, and when the person who shared the
//! file signs out.
//!
//! Home shows PNG, JPEG and WebP pictures of at most 12 KiB, so a normal photo
//! does not fit.
use elastos_capsule_os::{export_app, fits_as_picture, App, Bus, Document, Event, HostError};

/// More than Home shows as a picture, so that Home is the one that refuses.
const MOST: usize = 64 * 1024;

/// What the screen says about the shared file.
#[derive(Default)]
enum Shown {
    #[default]
    NoFile,
    Said(String),
    Picture,
}

#[derive(Default)]
struct Files {
    shown: Shown,
    file: Option<String>,
}

impl Files {
    /// Read the file and see how it can be shown.
    async fn look<B: Bus>(&mut self, bus: &mut B) -> Shown {
        let file = self.file.clone().unwrap_or_default();
        let bytes = match bus.read_bytes(&file, MOST).await {
            Ok(bytes) => bytes,
            Err(why) => return Shown::Said(format!("Home refused: {why}")),
        };
        let kind = bytes.get(..4).unwrap_or_default();
        if !matches!(kind, b"\x89PNG" | b"RIFF") && !kind.starts_with(b"\xFF\xD8") {
            // A screen takes no control characters.
            let text = String::from_utf8_lossy(&bytes);
            let text: String = text.chars().filter(|ch| !ch.is_control()).take(200).collect();
            return Shown::Said(format!("The file says: {text}"));
        }
        self.shown = Shown::Picture;
        if fits_as_picture(&bytes) {
            return Shown::Picture;
        }
        // An app can stop here. This one asks Home too, to show its answer.
        let home = match self.screen() {
            Ok(page) => bus.present(&page).await,
            Err(why) => Err(why.into()),
        };
        Shown::Said(match home {
            Err(why) => format!("Home refused: {why}"),
            Ok(()) => "Home showed what the library would not.".into(),
        })
    }
}

impl App for Files {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Shared file")?;
        page.file_picker("choose", "Choose a file")?;
        match (&self.shown, &self.file) {
            (Shown::Said(words), _) => page.paragraph(words)?,
            (Shown::Picture, Some(file)) => {
                page.paragraph("The file is a picture.")?;
                page.picture(file, "The picture you chose")?;
            }
            _ => page.paragraph("No file chosen yet.")?,
        }
        if self.file.is_some() {
            page.button("again", "Read it again")?;
        }
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        match event {
            Event::FilePicked { grant, .. } => {
                self.file = Some(grant);
                self.shown = self.look(bus).await;
            }
            Event::Pressed(_) => self.shown = self.look(bus).await,
            Event::Cancelled(_) => self.shown = Shown::Said("You chose no file.".into()),
            Event::GrantRevoked(ended) if Some(&ended) == self.file.as_ref() => {
                self.shown = Shown::Said("The file is no longer shared.".into());
            }
            _ => {}
        }
        Ok(())
    }
}

export_app!(Files);
