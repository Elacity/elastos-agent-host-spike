//! The second check of a paid app: the app itself asks whose it is.
//!
//! Home looks whether the person holds the item before it starts a paid app. The
//! app does not take that for granted. With [`export_paid_app!`](crate::export_paid_app)
//! it asks Home once more, with a question of its own that nobody saw before,
//! and shows nothing of itself until the signed answer fits: this item, this
//! person, this start, this question, not older than a minute. A no, no answer
//! and a wrong answer are three different screens, and each has a button to ask
//! again.
//!
//! What this cannot find out: the app learns from Home which key is Home's. A Home
//! that somebody changed on purpose can sign its own yes.

use std::future::Future;
use std::marker::PhantomData;

use crate::signed::Key;
use crate::{App, Bus, Document, Event, HostError, News};

/// What the signature is for.
const DOMAIN: &[u8] = b"elastos.access-proof/v1\0";
/// The longest life of an answer that an app accepts. A longer one could be kept.
const MAX_SECONDS: u64 = 60;
const AGAIN: &str = "elastos.ask-for-the-pass-again";

/// Home's answer, as `elastos:access/proof` gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proof {
    /// The item as chain, contract and number: `base:0x1431…:7`.
    pub item: String,
    /// The person of this start, by a name that does not say who they are.
    pub holder: String,
    /// The state of the chain that Home looked at.
    pub block: u64,
    pub session: String,
    pub nonce: Vec<u8>,
    /// Seconds since 1970, as `checked_at`.
    pub expires_at: u64,
    pub checked_at: u64,
    pub signer: String,
    pub signature: Vec<u8>,
}

/// What the app knows by itself when it asks.
#[derive(Clone, Copy, Debug)]
pub struct Question<'a> {
    pub item: &'a str,
    pub holder: &'a str,
    /// This Home, as `identity.context` names the device.
    pub home: &'a str,
    pub session: &'a str,
    /// 16 to 64 random bytes, new ones each time.
    pub nonce: &'a [u8],
}

impl Proof {
    /// Whether this Home signed this answer to exactly this question.
    pub fn answers(&self, question: &Question<'_>) -> bool {
        let lasts = self.expires_at.checked_sub(self.checked_at);
        let fits = self.item == question.item
            && self.holder == question.holder
            && self.session == question.session
            && self.nonce == question.nonce
            && self.signer == question.home
            && ![question.item, question.holder, question.session].contains(&"")
            && (16..=64).contains(&question.nonce.len())
            && lasts.is_some_and(|lasts| (1..=MAX_SECONDS).contains(&lasts));
        fits && self.is_signed().unwrap_or(false)
    }

    fn is_signed(&self) -> Option<bool> {
        let signature = self.signature.as_slice().try_into().ok()?;
        let sized = |bytes: &[u8]| {
            let size = u16::try_from(bytes.len()).ok()?.to_be_bytes();
            Some([&size, bytes].concat())
        };
        let said = [
            DOMAIN,
            &sized(self.item.as_bytes())?,
            &sized(self.holder.as_bytes())?,
            &self.block.to_be_bytes(),
            &sized(self.session.as_bytes())?,
            &self.expires_at.to_be_bytes(),
            &sized(self.signer.as_bytes())?,
            &sized(&self.nonce)?,
        ]
        .concat();
        Some(Key::named(&self.signer)?.signed(signature, &said))
    }
}

/// Why Home gave no proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    /// The person does not hold the item now.
    NotHeld,
    /// Home could not find out. This is neither a yes nor a no.
    Unknown,
}

/// How a paid app asks. [`export_paid_app!`](crate::export_paid_app) writes the
/// real one, a test its own.
pub trait Front {
    /// The item that opens the app. It is part of the program that the maker
    /// signed, so an answer about another item never opens it.
    const ITEM: &'static str;
    /// The person of this start. Home names them before any answer.
    fn holder() -> String;
    fn check(nonce: Vec<u8>) -> impl Future<Output = Result<Proof, No>>;
}

/// Whether the person holds the item now. An app asks this again where a sale in
/// between matters, such as before it does something for the person that lasts.
pub async fn check<F: Front>(bus: &mut impl Bus) -> Asked {
    let nonce = bus.random_fill(32);
    let who = bus.identity_context();
    let Some(home) = who.device else {
        return Asked::Wrong;
    };
    let holder = F::holder();
    match F::check(nonce.clone()).await {
        Ok(proof) => {
            let question = Question {
                item: F::ITEM,
                holder: &holder,
                home: &home,
                session: &who.session,
                nonce: &nonce,
            };
            match proof.answers(&question) {
                true => Asked::Held,
                false => Asked::Wrong,
            }
        }
        Err(No::NotHeld) => Asked::NotHeld,
        Err(No::Unknown) => Asked::Unknown,
    }
}

/// How a question for the pass ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Held,
    NotHeld,
    /// Home could not find out.
    Unknown,
    /// The answer is not one that this Home signed for this question.
    Wrong,
}

/// A paid app with the check around it. This is the app that Home starts.
pub struct Paid<A, F> {
    app: A,
    /// None until the first question is answered.
    asked: Option<Asked>,
    /// What Home told the app before the pass was known, such as the item to
    /// open. The app gets it with the yes.
    waiting: Vec<Event>,
    front: PhantomData<F>,
}

impl<A: Default, F> Default for Paid<A, F> {
    fn default() -> Self {
        Self {
            app: A::default(),
            asked: None,
            waiting: Vec::new(),
            front: PhantomData,
        }
    }
}

impl<A: App, F: Front> App for Paid<A, F> {
    fn screen(&self) -> Result<Document, String> {
        let (title, words) = match self.asked {
            Some(Asked::Held) => return self.app.screen(),
            None => ("One moment", "This app asks Home for your pass."),
            Some(Asked::NotHeld) => (
                "This app is closed",
                "You do not hold the pass for this app now. It opens again when you do.",
            ),
            Some(Asked::Unknown) => (
                "This app is closed",
                "Home cannot check your pass right now. Nothing is lost. Try again in a moment.",
            ),
            Some(Asked::Wrong) => (
                "This app is closed",
                "The answer of this Home does not fit this app.",
            ),
        };
        let mut page = Document::new();
        page.heading(1, title)?;
        page.paragraph(words)?;
        if self.asked.is_some() {
            page.button(AGAIN, "Check again")?;
        }
        Ok(page)
    }

    fn news(&self) -> Option<News> {
        match self.asked {
            Some(Asked::Held) => self.app.news(),
            _ => None,
        }
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        let again = matches!(&event, Event::Pressed(action) if action == AGAIN);
        if self.asked == Some(Asked::Held) {
            // A second press on the button of the screen before is not for the app.
            return match again {
                true => Ok(()),
                false => self.app.on_event(event, bus).await,
            };
        }
        if again {
            // The last answer goes at once, not when the next one comes.
            self.asked = None;
            bus.present(&self.screen()?).await?;
        } else {
            self.waiting.push(event);
        }
        if self.asked.is_none() {
            let asked = check::<F>(bus).await;
            self.asked = Some(asked);
            if asked == Asked::Held {
                for event in std::mem::take(&mut self.waiting) {
                    self.app.on_event(event, bus).await?;
                }
            }
        }
        Ok(())
    }
}

/// Make `$app` the program of a paid app. It is [`export_app!`](crate::export_app)
/// with the second check around the app: see [`pass`](crate::pass). `$item` is the
/// item that `access` in `capsule.json` names, as `chain:contract:number`. An app
/// whose packages do not lie in `wit/` names the folders of core, ui, modules and
/// access, in this order. `elastos capsule init --paid` writes a project that has the
/// same check in `lib/elastos-pass`.
#[macro_export]
macro_rules! export_paid_app {
    ($app:ty, $item:expr) => {
        $crate::export_paid_app!(
            $app, $item,
            "wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1", "wit/access-0.1"
        );
    };
    ($app:ty, $item:expr, $core:literal, $ui:literal, $modules:literal, $access:literal) => {
        mod elastos_pass {
            wit_bindgen::generate!({
                path: $access,
                inline: "package elastos:paid; world front { import elastos:access/proof@0.1.0; }",
                world: "elastos:paid/front",
                generate_all,
            });
            use elastos::access::proof::{check, holder, AccessError};
            use $crate::pass::{No, Proof};

            /// How this app asks for its pass: `pass::check::<Front>(home)`.
            pub struct Front;

            impl $crate::pass::Front for Front {
                const ITEM: &'static str = $item;

                fn holder() -> String {
                    holder()
                }

                async fn check(nonce: Vec<u8>) -> Result<Proof, No> {
                    let answer = check(nonce).await.map_err(|why| match why {
                        AccessError::Denied(_) => No::NotHeld,
                        AccessError::Invalid(_) | AccessError::Unavailable(_) => No::Unknown,
                    })?;
                    Ok(Proof {
                        item: answer.item_id,
                        holder: answer.holder,
                        block: answer.block,
                        session: answer.session,
                        nonce: answer.nonce,
                        expires_at: answer.expires_at,
                        checked_at: answer.checked_at,
                        signer: answer.signer_did,
                        signature: answer.signature,
                    })
                }
            }
        }
        $crate::export_app!(
            $crate::pass::Paid<$app, elastos_pass::Front>,
            $core, $ui, $modules
        );
    };
}

#[cfg(test)]
mod tests;
