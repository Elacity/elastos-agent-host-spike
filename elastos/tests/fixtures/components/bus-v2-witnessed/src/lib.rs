//! A small paid app that does not have to believe its Home. It shows its paid
//! content only after more than half of the nodes that its own signed manifest
//! names have signed its fresh challenge. Home carries their answers, and what
//! Home says itself opens nothing.
wit_bindgen::generate!({
    inline: "package elastos:paid-app; world paid { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:access/proof@0.1.0; }",
    path: ["../../../../wit/packages-earlier/core-0.1", "../../../../wit/packages-earlier/ui-0.2", "../../../../wit/packages-earlier/access-0.1"],
    world: "elastos:paid-app/paid",
    generate_all,
});

use elastos::access::proof::{check, holder, AccessError};
use elastos::core::types::{BusError, Event};
use elastos::ui::ui::{present, Block, Button, Span};
use elastos::core::{identity, random};
use elastos_common::access_witness::{policy_of, WitnessCount, WitnessQuestion};
use elastos_common::AccessProof;

/// The item this app sells and the nodes it believes. Both are part of the code
/// that the publisher signed, so Home cannot name others.
const MANIFEST: &str = include_str!("../capsule.json");

/// How many witnesses said yes, when that is enough. Every call with the same
/// challenge brings the answer of another witness.
async fn witnessed(session: &str) -> Result<usize, String> {
    let policy = policy_of(MANIFEST).ok_or("this app names no item")?;
    let (nonce, holder, item) = (random::fill(32), holder(), policy.canonical_item_id());
    let mut count = WitnessCount::new(WitnessQuestion {
        witnesses: &policy.witnesses,
        item_id: &item,
        holder: &holder,
        session,
        nonce: &nonce,
    });
    let mut why = String::from("too few witnesses");
    for _ in &policy.witnesses {
        let answer = check(nonce.clone()).await.map_err(|error| match error {
            AccessError::Denied(why) => format!("refused: {why}"),
            AccessError::Invalid(why) => format!("invalid: {why}"),
            AccessError::Unavailable(why) => format!("unavailable: {why}"),
        })?;
        let proof = AccessProof {
            item_id: answer.item_id,
            holder_did: answer.holder,
            block: answer.block,
            session: answer.session,
            expires_at: answer.expires_at,
            signer_did: answer.signer_did,
            nonce: answer.nonce,
        };
        if let Err(error) = count.add(&proof, &answer.signature) {
            why = error.to_string();
        }
        if count.enough() {
            return Ok(count.yes());
        }
    }
    Err(why)
}

async fn show(session: &str) -> Result<(), BusError> {
    let text = |text: String| Block::Paragraph(vec![Span::Plain(text)]);
    present(vec![
        text(match witnessed(session).await {
            Ok(yes) => format!("paid-content-unlocked by {yes} witnesses"),
            Err(why) => format!("Locked: {why}"),
        }),
        Block::Button(Button {
            action: "again".into(),
            label: vec![Span::Plain("Check again".into())],
            grant: None,
        }),
    ])
    .await
}

struct Paid;

impl exports::elastos::core::lifecycle::Guest for Paid {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let session = identity::context().session;
        show(&session).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Pressed(action) if action == "again" => show(&session).await?,
                Event::Closed | Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}

export!(Paid);
