//! The app's own check of its pass, against the one that Home's crates have, and
//! a Home that answers with something else.

use std::cell::RefCell;

use ed25519_dalek::{Signer, SigningKey};
use elastos_common::access_proof::{self, AccessProof, AccessProofChallenge};

use super::*;
use crate::fake::{drive, FakeHost};

const ITEM: &str = "base:0x1431cf1924654df027d9d7184a9e721b42a10ce4:7";
const HOLDER: &str = "holder-of-this-start";

fn home(seed: u8) -> (SigningKey, String) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let public = key.verifying_key().to_bytes();
    (key, access_proof::encode_did_key_ed25519(&public).unwrap())
}

/// The same answer in the words of Home's crates.
fn as_home_writes(proof: &Proof) -> AccessProof {
    AccessProof {
        item_id: proof.item.clone(),
        holder_did: proof.holder.clone(),
        block: proof.block,
        session: proof.session.clone(),
        expires_at: proof.expires_at,
        signer_did: proof.signer.clone(),
        nonce: proof.nonce.clone(),
    }
}

fn sign(mut proof: Proof, key: &SigningKey) -> Proof {
    let said = as_home_writes(&proof).canonical_bytes().unwrap();
    proof.signature = key.sign(&said).to_bytes().to_vec();
    proof
}

fn answer(nonce: &[u8]) -> Proof {
    let (key, signer) = home(9);
    let proof = Proof {
        item: ITEM.into(),
        holder: HOLDER.into(),
        block: 44,
        session: "start-1".into(),
        nonce: nonce.into(),
        expires_at: 1_800_000_060,
        checked_at: 1_800_000_000,
        signer,
        signature: Vec::new(),
    };
    sign(proof, &key)
}

#[test]
fn an_answer_counts_only_for_its_own_question() {
    let nonce = [5; 32];
    let (_, own) = home(9);
    let (stranger, other) = home(10);
    let question = Question {
        item: ITEM,
        holder: HOLDER,
        home: &own,
        session: "start-1",
        nonce: &nonce,
    };
    let good = answer(&nonce);
    type Change = Box<dyn Fn(&mut Proof)>;
    let mut wrong: Vec<(&str, Change)> = vec![
        ("nothing", Box::new(|_| {})),
        ("item", Box::new(|it| it.item = ITEM.replace(":7", ":8"))),
        ("holder", Box::new(|it| it.holder.push('2'))),
        ("block", Box::new(|it| it.block += 1)),
        ("session", Box::new(|it| it.session = "start-2".into())),
        ("question", Box::new(|it| it.nonce[0] ^= 1)),
        ("end", Box::new(|it| it.expires_at += 1)),
        ("over", Box::new(|it| it.checked_at = it.expires_at)),
        ("no signature", Box::new(|it| it.signature.clear())),
    ];
    let named = other.clone();
    wrong.push(("signer", Box::new(move |it| it.signer = named.clone())));
    for at in [0, 31, 32, 63] {
        wrong.push(("signature", Box::new(move |it| it.signature[at] ^= 1)));
    }
    for (what, change) in &wrong {
        let mut proof = good.clone();
        change(&mut proof);
        let trusted = [own.as_str()];
        let challenge = AccessProofChallenge {
            trusted_signer_dids: &trusted,
            expected_item_id: question.item,
            expected_holder_did: question.holder,
            expected_session: question.session,
            expected_nonce: question.nonce,
            now_unix_secs: proof.checked_at,
        };
        let home = access_proof::verify(&as_home_writes(&proof), &proof.signature, &challenge);
        assert_eq!(proof.answers(&question), home.is_ok(), "{what}: {home:?}");
        assert_eq!(home.is_ok(), *what == "nothing", "{what}");
    }

    // Signed well, and still no answer to this question: each is one that Home
    // gave for something else, or an old one.
    let mut proof = good.clone();
    proof.signer = other;
    assert!(!sign(proof, &stranger).answers(&question), "a stranger");
    let (key, _) = home(9);
    for (what, change) in &wrong {
        if ["item", "holder", "session", "question"].contains(what) {
            let mut proof = good.clone();
            change(&mut proof);
            assert!(!sign(proof, &key).answers(&question), "signed, {what}");
        }
    }
    let mut long = good.clone();
    long.expires_at += 1;
    assert!(!sign(long, &key).answers(&question), "good for too long");
    let mut nobody = good;
    nobody.holder.clear();
    let of_nobody = Question {
        holder: "",
        ..question
    };
    assert!(!nobody.answers(&of_nobody), "a person without a name");
}

/// A paid app that remembers what it was told.
#[derive(Default)]
struct Diary {
    told: Vec<Event>,
}

impl App for Diary {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.paragraph("what the person paid for")?;
        Ok(page)
    }

    fn news(&self) -> Option<News> {
        Some(News::pause(1000))
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _: &mut B) -> Result<(), HostError> {
        self.told.push(event);
        Ok(())
    }
}

type Next = Result<fn(Proof) -> Proof, No>;

thread_local! {
    /// What Home answers next. A yes is made for the question that comes.
    static NEXT: RefCell<Vec<Next>> = const { RefCell::new(Vec::new()) };
}

struct Script;

impl Front for Script {
    const ITEM: &'static str = ITEM;

    fn holder() -> String {
        HOLDER.into()
    }

    async fn check(nonce: Vec<u8>) -> Result<Proof, No> {
        let next = NEXT.with(|next| next.borrow_mut().remove(0));
        next.map(|change| change(answer(&nonce)))
    }
}

fn host() -> FakeHost {
    let mut host = FakeHost::new();
    host.random = vec![3; 32];
    host.identity.session = "start-1".into();
    host.identity.device = Some(home(9).1);
    host
}

#[test]
fn a_paid_app_shows_nothing_of_itself_before_the_yes_and_loses_nothing() {
    let (mut app, mut host) = (Paid::<Diary, Script>::default(), host());
    let shows = |app: &Paid<Diary, Script>, words: &str| {
        let page = format!("{:?}", app.screen().unwrap());
        assert!(page.contains(words), "{words}: {page}");
        assert_eq!(page.contains("paid for"), words == "paid for", "{page}");
        assert_eq!(app.news().is_some(), words == "paid for");
    };
    let again = || Event::Pressed(AGAIN.into());
    shows(&app, "asks Home for your pass");
    NEXT.with(|next| {
        next.replace(vec![
            Err(No::Unknown),
            Err(No::NotHeld),
            // An answer that Home did not sign for this item.
            Ok(|mut proof| {
                proof.item.push('7');
                proof
            }),
            Ok(|proof| proof),
        ])
    });
    let item = Event::Message(b"open this".to_vec());
    drive(app.on_event(item.clone(), &mut host)).unwrap();
    shows(&app, "cannot check your pass right now");
    // Home is asked again only when the person wants it.
    drive(app.on_event(Event::Opened, &mut host)).unwrap();
    shows(&app, "cannot check your pass right now");
    drive(app.on_event(again(), &mut host)).unwrap();
    shows(&app, "do not hold the pass");
    drive(app.on_event(again(), &mut host)).unwrap();
    shows(&app, "does not fit this app");
    assert!(app.app.told.is_empty());
    drive(app.on_event(again(), &mut host)).unwrap();
    shows(&app, "paid for");
    // Each new question took the old answer from the screen before it was asked.
    let between: Vec<_> = host
        .presented()
        .iter()
        .map(|page| format!("{page:?}"))
        .collect();
    assert_eq!(between.len(), 3);
    for page in between {
        assert!(page.contains("asks Home for your pass"), "{page}");
    }
    // A second press on the button that is gone is not the app's.
    drive(app.on_event(again(), &mut host)).unwrap();
    drive(app.on_event(Event::Closed, &mut host)).unwrap();
    assert_eq!(app.app.told, [item, Event::Opened, Event::Closed]);
    assert!(NEXT.with(|next| next.borrow().is_empty()));
}

#[test]
fn a_home_without_a_name_gets_no_yes() {
    let mut host = host();
    host.identity.device = None;
    assert_eq!(drive(check::<Script>(&mut host)), Asked::Wrong);
}
