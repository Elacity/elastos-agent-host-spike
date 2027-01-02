//! The small system of a copy that a person owns.
//!
//! Home checks before it starts the copy. This is the second check, made by the
//! copy itself: it asks Home with a challenge of its own, verifies the signed
//! answer, and shows the work only for a copy of exactly the edition that is
//! compiled into it. Every answer holds for a minute at most and never longer
//! than a loan, and then the copy asks again. When the answer is no, the work is
//! covered and keeps its place, and it goes on there when the copy is back.
//!
//! A work or an app is a type with [`Work`], and one line makes it a capsule:
//! `export_owned_copy!(MyWork, "../capsule.json", <four folders of packages>)`.

use elastos_capsule_os::{App, Bus, Document, Event, HostError, News};
use elastos_common::access_proof::{verify, AccessProof, AccessProofChallenge};
use std::future::Future;
use std::marker::PhantomData;

#[doc(hidden)]
pub use elastos_capsule_os;
#[doc(hidden)]
pub use elastos_common::access_proof::AccessProof as Proof;
/// Which copy it is: its number, of how many, and until when it is lent.
pub use elastos_common::owned_copy::OwnedCopyName as OwnedCopy;

/// The longest life this copy accepts for one answer of Home.
const MAX_SECONDS: u64 = 60;
const AGAIN: &str = "owned-copy.check-again";

/// What a maker writes: the screen for a copy, and how an event changes it.
/// Nothing of it runs before the copy has checked whose it is.
pub trait Work: Default {
    fn screen(&self, copy: &OwnedCopy) -> Result<Document, String>;

    fn on_event<B: Bus>(
        &mut self,
        event: Event,
        bus: &mut B,
    ) -> impl Future<Output = Result<(), HostError>>;
}

/// Home's answer: the signed proof, and the Unix second of its check.
pub struct Answer {
    pub proof: AccessProof,
    pub signature: Vec<u8>,
    pub checked_at: u64,
}

/// Why Home gave no proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum No {
    /// The person holds no copy now.
    NotHeld,
    /// Home could not find out.
    Unknown,
}

/// How a copy asks Home. [`export_owned_copy`] writes the real one.
pub trait Front {
    /// The app's own signed manifest, as it was when this code was compiled.
    const MANIFEST: &'static str;
    /// The person of this start, by a name that says nothing about them.
    fn holder() -> String;
    fn check(nonce: Vec<u8>) -> impl Future<Output = Result<Answer, No>>;
}

/// What the person reads while the work is covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cover {
    Asking,
    NotHeld,
    Unknown,
    /// The answer is not one that Home signed for this copy, now.
    Wrong,
}

/// A work with the check around it. This is the app that Home starts.
pub struct Owned<W, F> {
    work: W,
    copy: Option<OwnedCopy>,
    cover: Cover,
    next_ms: Option<u64>,
    front: PhantomData<F>,
}

impl<W: Work, F> Default for Owned<W, F> {
    fn default() -> Self {
        Self {
            work: W::default(),
            copy: None,
            cover: Cover::Asking,
            next_ms: None,
            front: PhantomData,
        }
    }
}

/// The item of the edition, out of the manifest that is part of this code.
fn item_of(manifest: &str) -> Option<String> {
    let mut manifest: serde_json::Value = serde_json::from_str(manifest).ok()?;
    let policy: elastos_common::AccessPolicy =
        serde_json::from_value(manifest["access"].take()).ok()?;
    Some(policy.canonical_item_id())
}

/// The copy that `answer` proves for this very question.
fn judge(
    answer: &Answer,
    nonce: &[u8],
    item: &str,
    holder: &str,
    home: &str,
    session: &str,
) -> Option<OwnedCopy> {
    let proof = &answer.proof;
    let copy: OwnedCopy = proof.item_id.parse().ok()?;
    let lasts = proof.expires_at.checked_sub(answer.checked_at)?;
    let fits = copy.item == item
        && lasts <= MAX_SECONDS
        && copy.lent_until.is_none_or(|end| proof.expires_at <= end);
    let challenge = AccessProofChallenge {
        trusted_signer_dids: &[home],
        // The number is covered by the signature; the edition was compared above.
        expected_item_id: &proof.item_id,
        expected_holder_did: holder,
        expected_session: session,
        expected_nonce: nonce,
        now_unix_secs: answer.checked_at,
    };
    (fits && verify(proof, &answer.signature, &challenge).is_ok()).then_some(copy)
}

impl<W: Work, F: Front> Owned<W, F> {
    async fn ask<B: Bus>(&mut self, bus: &mut B) {
        let nonce = bus.random_fill(32);
        let who = bus.identity_context();
        let (Some(home), Some(_), Some(item)) = (who.device, who.principal, item_of(F::MANIFEST))
        else {
            return self.close(Cover::Wrong);
        };
        match F::check(nonce.clone()).await {
            Ok(answer) => match judge(&answer, &nonce, &item, &F::holder(), &home, &who.session) {
                Some(copy) => {
                    let lasts = answer.proof.expires_at - answer.checked_at;
                    self.next_ms = Some(lasts * 1000);
                    self.copy = Some(copy);
                }
                None => self.close(Cover::Wrong),
            },
            // An owner in the middle of something is not put out because Home
            // could not find out just now. The end of a loan is known, so it holds.
            Err(No::Unknown) if self.copy.as_ref().is_some_and(|it| it.lent_until.is_none()) => {
                self.next_ms = Some(MAX_SECONDS * 1000);
            }
            Err(No::Unknown) => self.close(Cover::Unknown),
            Err(No::NotHeld) => self.close(Cover::NotHeld),
        }
    }

    fn close(&mut self, cover: Cover) {
        (self.copy, self.next_ms, self.cover) = (None, None, cover);
    }
}

impl<W: Work, F: Front> App for Owned<W, F> {
    fn screen(&self) -> Result<Document, String> {
        if let Some(copy) = &self.copy {
            return self.work.screen(copy);
        }
        let mut page = Document::new();
        let (title, words) = match self.cover {
            Cover::Asking => ("One moment", "This copy asks Home whose it is."),
            Cover::NotHeld => (
                "This copy is closed",
                "You do not hold this copy now. It opens again when you do.",
            ),
            Cover::Unknown => (
                "This copy is closed",
                "Home cannot check your copy right now. Nothing is lost. Try again in a moment.",
            ),
            Cover::Wrong => (
                "This copy is closed",
                "The answer of this Home does not fit this copy.",
            ),
        };
        page.heading(1, title)?;
        page.paragraph(words)?;
        if self.cover != Cover::Asking {
            page.button(AGAIN, "Check again")?;
        }
        Ok(page)
    }

    fn news(&self) -> Option<News> {
        self.next_ms.map(News::pause)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        let covered = self.copy.is_none();
        match &event {
            // The last answer has run out.
            Event::News(_) => {
                self.ask(bus).await;
                return Ok(());
            }
            Event::Pressed(action) if covered && action == AGAIN => {
                self.ask(bus).await;
                return Ok(());
            }
            Event::Opened if covered => self.ask(bus).await,
            _ => {}
        }
        // What happens while the work is covered is not for it.
        if self.copy.is_some() {
            self.work.on_event(event, bus).await?;
        }
        Ok(())
    }
}

/// Make `$work` the program that Home starts, with the second check around it.
/// `$manifest` is the capsule's own `capsule.json`, seen from the file with this
/// line. The four folders are the packages core, ui, modules and access of Home's
/// `elastos/wit/packages`, seen from the crate.
#[macro_export]
macro_rules! export_owned_copy {
    ($work:ty, $manifest:literal, $core:literal, $ui:literal, $modules:literal, $access:literal) => {
        mod elastos_owned_copy_front {
            wit_bindgen::generate!({
                inline: "package elastos:owned-copy; world front { import elastos:access/proof@0.1.0; }",
                path: $access,
                world: "elastos:owned-copy/front",
                generate_all,
            });
            use elastos::access::proof::{check, holder, AccessError};
            use $crate::{Answer, No, Proof};

            pub struct Front;

            impl $crate::Front for Front {
                const MANIFEST: &'static str = include_str!($manifest);

                fn holder() -> String {
                    holder()
                }

                async fn check(nonce: Vec<u8>) -> Result<Answer, No> {
                    let answer = check(nonce).await.map_err(|why| match why {
                        AccessError::Denied(_) => No::NotHeld,
                        AccessError::Invalid(_) | AccessError::Unavailable(_) => No::Unknown,
                    })?;
                    Ok(Answer {
                        proof: Proof {
                            item_id: answer.item_id,
                            holder_did: answer.holder,
                            block: answer.block,
                            session: answer.session,
                            expires_at: answer.expires_at,
                            signer_did: answer.signer_did,
                            nonce: answer.nonce,
                        },
                        signature: answer.signature,
                        checked_at: answer.checked_at,
                    })
                }
            }
        }
        $crate::elastos_capsule_os::export_app!(
            $crate::Owned<$work, elastos_owned_copy_front::Front>,
            $core,
            $ui,
            $modules
        );
    };
}

#[cfg(test)]
mod tests;
