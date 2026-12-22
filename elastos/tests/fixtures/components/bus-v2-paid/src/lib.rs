//! A small paid app. It shows its paid content only after it has checked,
//! with its own code, a proof that Home signed over its own fresh challenge.
wit_bindgen::generate!({
    inline: "package elastos:paid-app; world paid { include elastos:bus/product-capsule-v2@2.0.0; import elastos:access/proof@0.1.0; }",
    path: ["../../../../wit-bus-v2", "../../../../wit-access"],
    world: "elastos:paid-app/paid",
    generate_all,
});

use elastos::access::proof::{check, AccessError};
use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{present, Block, Button, Span};
use elastos::bus::{identity, random};
use elastos_common::access_proof::{verify, AccessProof, AccessProofChallenge};

/// The item this app sells. It is part of the code the publisher signed, so
/// a proof for any other item never opens it.
const ITEM: &str = "local-test:0xabababababababababababababababababababab:7";
/// The longest life the app accepts for a proof.
const MAX_SECONDS: u64 = 60;

/// A proof as it arrived, and what the app knows about it.
#[derive(Clone)]
struct Held {
    proof: AccessProof,
    signature: Vec<u8>,
    /// The app's own challenge, not the one the proof claims.
    nonce: Vec<u8>,
    checked_at: u64,
}

struct App {
    home: String,
    session: String,
    /// Fixed by the first proof that passes. A later one must name the same.
    holder: Option<String>,
    first: Option<Held>,
    /// The newest proof that arrived. A pasted proof must answer its challenge.
    last: Option<Held>,
}

impl App {
    async fn ask(&self) -> Result<Held, String> {
        let nonce = random::fill(32);
        let answer = check(nonce.clone()).await.map_err(|error| match error {
            AccessError::Denied(why) => format!("refused: {why}"),
            AccessError::Invalid(why) => format!("invalid: {why}"),
            AccessError::Unavailable(why) => format!("unavailable: {why}"),
        })?;
        // A proof that lasts longer than this could be kept and used again.
        if answer.expires_at > answer.checked_at.saturating_add(MAX_SECONDS) {
            return Err("access proof lasts too long".into());
        }
        Ok(Held {
            nonce,
            checked_at: answer.checked_at,
            signature: answer.signature,
            proof: AccessProof {
                item_id: answer.item_id,
                holder_did: answer.holder_did,
                block: answer.block,
                session: answer.session,
                expires_at: answer.expires_at,
                signer_did: answer.signer_did,
                nonce: answer.nonce,
            },
        })
    }

    /// `now` is the Unix second of Home's latest answer: the app's own clock
    /// counts only its sleeps.
    fn judge(&self, held: &Held, now: u64) -> Result<(), String> {
        let challenge = AccessProofChallenge {
            trusted_signer_dids: &[&self.home],
            expected_item_id: ITEM,
            expected_holder_did: self.holder.as_deref().unwrap_or(&held.proof.holder_did),
            expected_session: &self.session,
            expected_nonce: &held.nonce,
            now_unix_secs: now,
        };
        verify(&held.proof, &held.signature, &challenge).map_err(|error| error.to_string())
    }

    /// Asks again, and shows the content only if the new proof passes and
    /// `also`, when there is one, passes at that moment too.
    async fn show(
        &mut self,
        also: Option<&dyn Fn(&App, &Held) -> Result<(), String>>,
    ) -> Result<(), BusError> {
        let mut token = String::new();
        let outcome = match self.ask().await {
            Err(why) => Err(why),
            Ok(held) => {
                token = pack(&held);
                let passed = self.judge(&held, held.checked_at);
                if passed.is_ok() {
                    self.holder
                        .get_or_insert_with(|| held.proof.holder_did.clone());
                    self.first.get_or_insert_with(|| held.clone());
                }
                let outcome = passed.and_then(|()| also.map_or(Ok(()), |also| also(self, &held)));
                self.last = Some(held);
                outcome
            }
        };
        let text = |text: String| Block::Paragraph(vec![Span::Plain(text)]);
        let button = |action: &str, label: &str| Button {
            action: action.into(),
            label: vec![Span::Plain(label.into())],
            grant: None,
        };
        present(vec![
            text(match outcome {
                Ok(()) => "paid-content-unlocked".into(),
                Err(why) => format!("Locked: {why}"),
            }),
            Block::CodeBlock(token),
            Block::Button(button("again", "Check again")),
            Block::Button(button("first", "Use the first proof")),
            Block::Composer(button("other", "Use another proof")),
        ])
        .await
    }
}

/// The signed bytes and the signature, as text a person can copy.
fn pack(held: &Held) -> String {
    let mut bytes = held.proof.canonical_bytes().unwrap_or_default();
    bytes.extend_from_slice(&held.signature);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unpack(text: &str) -> Option<(AccessProof, Vec<u8>)> {
    let bytes = text.trim().as_bytes();
    let bytes: Vec<u8> = bytes
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<_>>()?;
    let (proof, signature) = bytes.split_at_checked(bytes.len().checked_sub(64)?)?;
    Some((
        AccessProof::from_canonical_bytes(proof).ok()?,
        signature.to_vec(),
    ))
}

struct Paid;

impl exports::elastos::bus::lifecycle::Guest for Paid {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let context = identity::context();
        let (Some(home), Some(_)) = (context.device, context.principal) else {
            return Err(BusError::Denied("no Home identity or no person".into()));
        };
        let mut app = App {
            home,
            session: context.session,
            holder: None,
            first: None,
            last: None,
        };
        app.show(None).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Pressed(action) if action == "again" => app.show(None).await?,
                Event::Pressed(action) if action == "first" => {
                    let first = app.first.clone();
                    app.show(Some(&move |app, now| match &first {
                        Some(first) => app.judge(first, now.checked_at),
                        None => Err("there is no first proof".into()),
                    }))
                    .await?;
                }
                Event::TextSubmitted((_, text)) => {
                    app.show(Some(&move |app, now| {
                        let (proof, signature) = unpack(&text).ok_or("not a proof")?;
                        let last = app.last.as_ref().ok_or("there is no earlier proof")?;
                        app.judge(
                            &Held {
                                proof,
                                signature,
                                ..last.clone()
                            },
                            now.checked_at,
                        )
                    }))
                    .await?;
                }
                Event::Closed | Event::StopRequested => break,
                _ => {}
            }
        }
        Ok(())
    }
}

export!(Paid);
