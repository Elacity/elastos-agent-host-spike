wit_bindgen::generate!({
    // From capsules/<name>, where a copy of this template belongs. An app outside
    // this repository begins with `elastos capsule init`, which brings these files.
    path: [
        "../../elastos/wit/packages/core-0.1",
        "../../elastos/wit/packages/ui-0.2",
    ],
    inline: "package elastos:example; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:example/app",
    generate_all,
});

use elastos::core::types::BusError;
use elastos::ui::ui::{present, Block, Span};
use exports::elastos::core::lifecycle::Event;

struct ExampleComponentApp;

impl exports::elastos::core::lifecycle::Guest for ExampleComponentApp {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let status = Span::Plain("Everything is fine.".to_string());
        present(vec![Block::Paragraph(vec![status])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) {
                break;
            }
        }
        Ok(())
    }
}

export!(ExampleComponentApp);
