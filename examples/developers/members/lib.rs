//! A paid app. Home opens it only for a person who holds the item. The app can ask Home again while it runs.

// [bindings]
wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/access-0.1"],
    inline: "package my:members; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:access/proof@0.1.0; }",
    world: "my:members/app",
    generate_all,
});
// [/bindings]

use elastos::access::proof::{check, holder, AccessError};
use elastos::core::types::BusError;
use elastos::ui::ui::{present, Block, Button, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};

struct Members;

impl Guest for Members {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut shown = show("Welcome. You hold the item.".into()).await?;
        while let Some(event) = events.next().await {
            match event {
                // A press for an earlier screen is not one for this screen.
                Event::Input(Input {
                    revision,
                    deed: Deed::Pressed,
                    ..
                }) if revision == shown => {
                    shown = show(ask_again().await).await?;
                }
                Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}

// [check]
/// Home looks at the chain again and signs what it found, over bytes that only this question has.
async fn ask_again() -> String {
    let question = elastos::core::random::fill(32);
    match check(question.clone()).await {
        // A value good only for this app and this start. It does not say who the person is.
        Ok(proof) if proof.nonce == question && proof.holder == holder() => {
            format!("Still yours, as of block {}.", proof.block)
        }
        Ok(_) => "This answer belongs to another question.".into(),
        Err(AccessError::Denied(why)) => format!("No longer yours: {why}"),
        Err(AccessError::Invalid(why)) => format!("The question was wrong: {why}"),
        Err(AccessError::Unavailable(why)) => format!("Nobody can tell now: {why}"),
    }
}
// [/check]

/// The answer is the revision of this screen. Every input names the one it was made on.
async fn show(text: String) -> Result<u64, BusError> {
    present(vec![
        Block::Heading((1, vec![Span::Plain("Members".into())])),
        Block::Paragraph(vec![Span::Plain(text)]),
        Block::Button(Button {
            action: "check".into(),
            label: vec![Span::Plain("Check again".into())],
            grant: None,
        }),
    ])
    .await
}

export!(Members);
