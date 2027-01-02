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
//! file in `modules/`. Home checks them when `elastos stage-bundle` installs the
//! app and again at every start. The app checks them once more here, with the
//! same code, and then asks ElastOS to run exactly the bytes it checked.
wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1"],
    inline: "package elastos:parts-demo; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; }",
    world: "elastos:parts-demo/app",
    generate_all,
});

use elastos::core::types::BusError;
use elastos::modules::modules;
use elastos::ui::ui::{present, Block, Button, Span};
use elastos_module_record::load_signed_wasm_dependencies;
use exports::elastos::core::lifecycle::{Deed, Event, Input};

const PART: &str = "greeting";

struct Capsule;

/// The loader: every part this app may run, or the reason there is none.
fn checked_part(given: modules::BundleInputs) -> Result<Vec<u8>, BusError> {
    let publishers: Vec<&str> = given.trusted_creators.iter().map(String::as_str).collect();
    let files = given.dependencies.into_iter();
    let files = files.map(|file| (file.name, file.bytes)).collect();
    load_signed_wasm_dependencies(&given.root, files, &publishers)
        .map_err(|error| BusError::Denied(error.to_string()))?
        .remove(PART)
        .ok_or_else(|| BusError::NotFound(format!("missing dependency: {PART}")))
}

/// Text for the screen. Home takes up to 1,000 bytes in one span and no
/// control characters but newline and tab, and an answer can be longer.
fn spans(text: &str) -> Vec<Span> {
    let mut lines = vec![String::new()];
    for letter in text.chars() {
        if letter.is_control() && letter != '\n' && letter != '\t' {
            continue;
        }
        if lines[lines.len() - 1].len() + letter.len_utf8() > 1000 {
            lines.push(String::new());
        }
        lines.last_mut().expect("one line").push(letter);
    }
    lines.into_iter().map(Span::Plain).collect()
}

fn screen(text: &str) -> Vec<Block<'_>> {
    vec![
        Block::Heading((1, vec![Span::Plain("Parts".into())])),
        Block::Paragraph(spans(text)),
        Block::Composer(Button {
            action: "ask".into(),
            label: vec![Span::Plain("Send words to the part".into())],
            grant: None,
        }),
    ]
}

impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let part = checked_part(modules::inputs()?)?;
        let mut words = "hello".to_string();
        loop {
            let answer =
                modules::instantiate(PART.into(), part.clone(), words.into_bytes()).await?;
            present(screen(&String::from_utf8_lossy(&answer))).await?;
            words = loop {
                match events.next().await {
                    Some(Event::Input(Input {
                        action,
                        deed: Deed::Text(text),
                        ..
                    })) if action == "ask" => break text,
                    Some(Event::StopRequested) | None => return Ok(()),
                    Some(_) => {}
                }
            };
        }
    }
}

export!(Capsule);
