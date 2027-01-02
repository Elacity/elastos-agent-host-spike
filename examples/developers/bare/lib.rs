//! An app without the app library: the one function that Home calls, and the calls that it makes.

// [app]
wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2"],
    inline: "package my:bare; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "my:bare/app",
    generate_all,
});

use elastos::core::types::BusError;
use elastos::ui::ui::{present, Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};

struct Bare;

impl Guest for Bare {
    /// Home starts the app here. The app ends when this returns.
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut presses = 0;
        let mut shown = show(presses).await?;
        while let Some(event) = events.next().await {
            match event {
                // A press for an earlier screen is not one for this screen.
                Event::Input(Input {
                    revision,
                    deed: Deed::Pressed,
                    ..
                }) if revision == shown => {
                    presses += 1;
                    shown = show(presses).await?;
                }
                Event::StopRequested => break, // Home gives the app a moment to return
                _ => {}
            }
        }
        Ok(())
    }
}

// [show]
/// The answer is the revision of this screen. Every input names the one it was made on.
async fn show(presses: u32) -> Result<u64, BusError> {
    present(vec![
        Block::Paragraph(vec![Span::Plain(format!("Presses: {presses}"))]),
        Block::Button(Button {
            action: "add".into(),
            label: vec![Span::Plain("Add one".into())],
            grant: None,
        }),
    ])
    .await
}
// [/show]

export!(Bare);
// [/app]
