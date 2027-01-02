//! The program that Home starts: one turn, one scene.
use crate::View;

wit_bindgen::generate!({
    path: ["../../elastos/wit/packages/core-0.1", "../../elastos/wit/packages/home-view-0.1"],
    inline: "package elastos:home-desk; world view { import elastos:home-view/desk@0.1.0; export elastos:core/lifecycle@0.1.0; }",
    world: "elastos:home-desk/view",
    generate_all,
});

use elastos::core::types::BusError;
use elastos::home_view::desk;
use exports::elastos::core::lifecycle::Event;

struct Program;

impl exports::elastos::core::lifecycle::Guest for Program {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut view = View::default();
        while let Some(event) = events.next().await {
            match event {
                Event::StopRequested => break,
                Event::Message(bytes) => {
                    let Some(scene) = view.answer(&bytes) else {
                        continue;
                    };
                    desk::show(scene.map_err(BusError::Internal)?).await?;
                }
                // The rest belongs to the screens of apps.
                _ => {}
            }
        }
        Ok(())
    }
}

export!(Program);
