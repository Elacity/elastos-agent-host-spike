//! An app built from two parts: this program and `modules/greeting.wasm`.
//!
//! Build it with the program people install, from this folder:
//!
//! ```text
//! cargo build --release --target wasm32-unknown-unknown --manifest-path part/Cargo.toml
//! mkdir modules && cp part/target/wasm32-unknown-unknown/release/greeting.wasm modules/
//! elastos keys publisher
//! elastos capsule build . --sign-key-file <the path it printed>
//! elastos sign-bundle dist/bundle
//! ```
//!
//! The build signs this program together with the name and SHA-256 of each
//! file in `modules/`. Home checks them when the app is installed and again at
//! every start. The app checks them once more here, with the same code, and
//! then asks ElastOS to run exactly the bytes it checked.
wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });

use elastos::bus::modules;
use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{present, Block, Button, Span};
use elastos_module_record::load_signed_wasm_dependencies;

const PART: &str = "greeting";

struct Capsule;

/// The loader: every part this app may run, or the reason there is none.
fn checked_part() -> Result<Vec<u8>, BusError> {
    let given = modules::inputs()?;
    let publishers: Vec<&str> = given.trusted_creators.iter().map(String::as_str).collect();
    let files = given.dependencies.into_iter();
    let files = files.map(|file| (file.name, file.bytes)).collect();
    load_signed_wasm_dependencies(&given.root, files, &publishers)
        .map_err(|error| BusError::Denied(error.to_string()))?
        .remove(PART)
        .ok_or_else(|| BusError::NotFound(format!("missing dependency: {PART}")))
}

fn screen(text: &str) -> Vec<Block> {
    vec![
        Block::Heading((1, vec![Span::Plain("Parts".into())])),
        Block::Paragraph(vec![Span::Plain(text.into())]),
        Block::Composer(Button {
            action: "ask".into(),
            label: vec![Span::Plain("Send words to the part".into())],
            grant: None,
        }),
    ]
}

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let part = checked_part()?;
        let mut words = "hello".to_string();
        loop {
            let answer =
                modules::instantiate(PART.into(), part.clone(), words.into_bytes()).await?;
            present(screen(&String::from_utf8_lossy(&answer))).await?;
            words = loop {
                match events.next().await {
                    Some(Event::TextSubmitted((action, text))) if action == "ask" => break text,
                    Some(Event::StopRequested) | None => return Ok(()),
                    Some(_) => {}
                }
            };
        }
    }
}

export!(Capsule);
