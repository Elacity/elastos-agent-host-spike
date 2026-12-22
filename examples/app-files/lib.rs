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
//! The person chooses the file in Home. The app gets a grant for that one file
//! and reads it through `elastos://picker/selection`. It never learns the
//! file's name or folder. The grant ends when it is revoked, when the app
//! stops, and when the person who shared the file signs out.
//!
//! Home shows PNG, JPEG and WebP pictures of at most 12 KiB, so a normal photo
//! does not fit.
wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });

use elastos::bus::providers;
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{present, Block, Button, Image, Span};

const CHOSEN: &str = "elastos://picker/selection";
/// More than Home shows as a picture, so that Home is the one that refuses.
const MOST: usize = 64 * 1024;

struct Capsule;

/// What the screen says about the shared file.
enum Shown {
    Nothing(&'static str),
    Text(String),
    Picture,
    Refused(String),
}

/// The whole file, or the reason there is none.
async fn read(resource: &str, grant: &str) -> Result<Vec<u8>, BusError> {
    let request = InvokeRequest {
        resource: resource.into(),
        operation: "read".into(),
        grant: Some(grant.into()),
        params: format!(r#"{{"max_bytes":{MOST}}}"#).into_bytes(),
    };
    let (_, body, trailer) = providers::invoke(request, None).await?;
    let bytes = body.collect().await;
    // Only this answer says that the bytes are the whole file.
    trailer.await?;
    Ok(bytes)
}

fn is_picture(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG") || bytes.starts_with(b"\xff\xd8\xff") || bytes.starts_with(b"RIFF")
}

async fn look(resource: &str, grant: &str) -> Shown {
    match read(resource, grant).await {
        Ok(bytes) if is_picture(&bytes) => Shown::Picture,
        Ok(bytes) => Shown::Text(String::from_utf8_lossy(&bytes).chars().take(200).collect()),
        Err(error) => Shown::Refused(format!("{error:?}")),
    }
}

fn button(action: &str, label: &str) -> Button {
    Button {
        action: action.into(),
        label: vec![Span::Plain(label.into())],
        grant: None,
    }
}

fn screen(shown: &Shown, grant: Option<&str>) -> Vec<Block> {
    let mut blocks = vec![
        Block::Heading((1, vec![Span::Plain("Shared file".into())])),
        Block::FilePickerIntent(button("choose", "Choose a file")),
    ];
    let words = match shown {
        Shown::Nothing(words) => (*words).to_string(),
        Shown::Text(text) => format!("The file says: {text}"),
        Shown::Picture => "The file is a picture.".into(),
        Shown::Refused(why) => format!("Home refused: {why}"),
    };
    blocks.push(Block::Paragraph(vec![Span::Plain(words)]));
    if let (Shown::Picture, Some(grant)) = (shown, grant) {
        blocks.push(Block::MediaSurface(Image {
            grant: grant.into(),
            alt: "The picture you chose".into(),
        }));
    }
    if grant.is_some() {
        blocks.push(Block::Button(button("again", "Read it again")));
    }
    blocks
}

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut grant: Option<String> = None;
        let mut shown = Shown::Nothing("No file chosen yet.");
        loop {
            if let Err(error) = present(screen(&shown, grant.as_deref())).await {
                // Home may refuse a picture that the app could read.
                present(screen(&Shown::Refused(format!("{error:?}")), grant.as_deref())).await?;
            }
            shown = loop {
                match events.next().await {
                    Some(Event::FilePicked((_, given))) => {
                        let seen = look(CHOSEN, &given).await;
                        grant = Some(given);
                        break seen;
                    }
                    Some(Event::Cancelled(_)) => break Shown::Nothing("You chose no file."),
                    Some(Event::Pressed(action)) if action == "again" => {
                        break look(CHOSEN, grant.as_deref().unwrap_or_default()).await;
                    }
                    Some(Event::GrantRevoked(ended)) if Some(&ended) == grant.as_ref() => {
                        break Shown::Nothing("The file is no longer shared.");
                    }
                    Some(Event::StopRequested) | None => return Ok(()),
                    Some(_) => {}
                }
            };
        }
    }
}

export!(Capsule);
