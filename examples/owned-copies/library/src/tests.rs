use super::*;
use ed25519_dalek::{Signer, SigningKey};
use elastos_capsule_os::fake::{drive, FakeHost};
use elastos_capsule_os::Block;
use std::cell::RefCell;

const ITEM: &str = "owned-copies-test:0xabababababababababababababababababababab:1";
const NOW: u64 = 1_700_000_000;

/// What Home says next, and the change somebody made to it on the way.
#[derive(Clone)]
struct Says {
    copy: Result<String, No>,
    lasts: u64,
    signer: u8,
    holder: &'static str,
    session: &'static str,
    /// Home's answer to an earlier question.
    old: bool,
    /// The number was changed after Home signed it.
    forged: bool,
}

fn yes(copy: &str) -> Says {
    Says {
        copy: Ok(format!("{ITEM}{copy}")),
        lasts: 60,
        signer: 1,
        holder: "holder:ada",
        session: "session-1",
        old: false,
        forged: false,
    }
}

fn no(why: No) -> Says {
    Says {
        copy: Err(why),
        ..yes("#1/3")
    }
}

thread_local! {
    static HOME: RefCell<Says> = RefCell::new(yes("#1/3"));
    static ASKED: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

fn home_says(says: Says) {
    HOME.set(says);
}

struct Home;

impl Front for Home {
    const MANIFEST: &'static str = r#"{"name": "poems", "access": {"chain": "owned-copies-test",
        "contract": "0xABababababababababababababababababababab", "item_id": "1"}}"#;

    fn holder() -> String {
        "holder:ada".into()
    }

    async fn check(nonce: Vec<u8>) -> Result<Answer, No> {
        ASKED.with_borrow_mut(|asked| asked.push(nonce.clone()));
        let says = HOME.with_borrow(Says::clone);
        let key = SigningKey::from_bytes(&[says.signer; 32]);
        let mut proof = AccessProof {
            item_id: says.copy?,
            holder_did: says.holder.into(),
            block: 9,
            session: says.session.into(),
            expires_at: NOW + says.lasts,
            signer_did: did(says.signer),
            nonce: if says.old { vec![9; 32] } else { nonce },
        };
        let signature = key.sign(&proof.canonical_bytes().unwrap());
        if says.forged {
            proof.item_id = format!("{ITEM}#2/3");
        }
        Ok(Answer {
            proof,
            signature: signature.to_bytes().to_vec(),
            checked_at: NOW,
        })
    }
}

fn did(seed: u8) -> String {
    let key = SigningKey::from_bytes(&[seed; 32]).verifying_key();
    let mut bytes = vec![0xed, 0x01];
    bytes.extend_from_slice(key.as_bytes());
    format!("did:key:z{}", base58(&bytes))
}

fn base58(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut digits: Vec<u8> = Vec::new();
    for byte in bytes {
        let mut carry = u32::from(*byte);
        for digit in &mut digits {
            carry += u32::from(*digit) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let letters = digits
        .iter()
        .rev()
        .map(|digit| LETTERS[usize::from(*digit)]);
    letters.map(char::from).collect()
}

/// A work that counts what a person did in it.
#[derive(Default)]
struct Poems(u32);

impl Work for Poems {
    fn screen(&self, copy: &OwnedCopy) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "the poem")?;
        page.paragraph(&format!("copy {} page {}", copy.number, self.0))?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _: &mut B) -> Result<(), HostError> {
        if let Event::Pressed(_) = event {
            self.0 += 1;
        }
        Ok(())
    }
}

struct Started {
    app: Owned<Poems, Home>,
    host: FakeHost,
}

impl Started {
    fn new() -> Self {
        let mut host = FakeHost::new();
        host.identity.device = Some(did(1));
        host.identity.principal = Some("person".into());
        host.identity.session = "session-1".into();
        host.random = vec![5; 32];
        let app = Owned::default();
        Self { app, host }
    }

    fn event(&mut self, event: Event) -> String {
        drive(self.app.on_event(event, &mut self.host)).unwrap();
        self.shows()
    }

    fn open(says: Says) -> (Self, String) {
        home_says(says);
        let mut started = Self::new();
        assert!(!started.shows().contains("poem"), "shown before the check");
        let shows = started.event(Event::Opened);
        (started, shows)
    }

    fn press(&mut self, action: &str) -> String {
        self.event(Event::Pressed(action.into()))
    }

    /// The time of the last answer is over.
    fn later(&mut self) -> String {
        self.event(Event::News(Ok(Vec::new())))
    }

    fn shows(&self) -> String {
        format!("{:?}", self.app.screen().unwrap().blocks())
    }

    fn asks_again_in(&self) -> Option<u64> {
        self.app.news().map(|news| {
            assert!(news.call.resource.is_empty(), "a pause asks for nothing");
            news.after_ms
        })
    }
}

#[test]
fn a_work_opens_only_for_a_copy_of_its_own_edition() {
    let (mut poems, shows) = Started::open(yes("#2/3"));
    assert!(shows.contains("copy 2 page 0"), "{shows}");
    assert_eq!(poems.asks_again_in(), Some(60_000));
    assert!(poems.press("next").contains("copy 2 page 1"));

    let wrong = [
        ("no number", yes("")),
        ("a number that is none", yes("#4/3")),
        (
            "another signer",
            Says {
                signer: 2,
                ..yes("#1/3")
            },
        ),
        (
            "another person",
            Says {
                holder: "holder:ben",
                ..yes("#1/3")
            },
        ),
        (
            "another start",
            Says {
                session: "session-2",
                ..yes("#1/3")
            },
        ),
        (
            "an old answer",
            Says {
                old: true,
                ..yes("#1/3")
            },
        ),
        (
            "a changed number",
            Says {
                forged: true,
                ..yes("#1/3")
            },
        ),
        (
            "an answer that lasts too long",
            Says {
                lasts: 61,
                ..yes("#1/3")
            },
        ),
        (
            "an answer that has ended",
            Says {
                lasts: 0,
                ..yes("#1/3")
            },
        ),
        (
            "an answer that outlasts the loan",
            Says {
                lasts: 31,
                ..yes(&format!("#1/3~{}", NOW + 30))
            },
        ),
        (
            "another edition",
            Says {
                copy: Ok(
                    "owned-copies-test:0xabababababababababababababababababababab:2#1/3".into(),
                ),
                ..yes("#1/3")
            },
        ),
    ];
    for (what, says) in wrong {
        let (mut poems, shows) = Started::open(says);
        assert!(shows.contains("does not fit this copy"), "{what}: {shows}");
        assert!(!poems.press("next").contains("poem"), "{what}");
        assert_eq!(
            (poems.app.work.0, poems.asks_again_in()),
            (0, None),
            "{what}"
        );
    }
}

#[test]
fn every_question_is_new() {
    ASKED.with_borrow_mut(Vec::clear);
    let (mut poems, _) = Started::open(yes("#1/3"));
    poems.host.random = vec![6; 32];
    poems.later();
    let asked = ASKED.with_borrow(Vec::clone);
    assert_eq!(asked, [vec![5; 32], vec![6; 32]]);
}

/// The end of a loan covers the work by itself, and the place in it is kept.
#[test]
fn a_loan_closes_at_its_end_and_goes_on_later_where_it_was() {
    let lent = |left: u64| Says {
        lasts: left.min(60),
        ..yes(&format!("#1/3~{}", NOW + left))
    };
    let (mut poems, shows) = Started::open(lent(90));
    assert!(shows.contains("copy 1"), "{shows}");
    assert_eq!(poems.asks_again_in(), Some(60_000));
    poems.press("next");
    home_says(lent(30));
    poems.later();
    assert_eq!(poems.asks_again_in(), Some(30_000));
    home_says(no(No::NotHeld));
    let shows = poems.later();
    assert!(shows.contains("You do not hold this copy now"), "{shows}");
    assert_eq!(poems.asks_again_in(), None);
    // Nothing that is pressed now reaches the work.
    assert!(poems.press("next").contains("closed"));
    home_says(yes("#1/3"));
    let shows = poems.press(AGAIN);
    assert!(shows.contains("copy 1 page 1"), "{shows}");
}

#[test]
fn an_owner_goes_on_while_home_cannot_find_out_and_a_borrower_does_not() {
    let (mut poems, _) = Started::open(yes("#1/3"));
    home_says(no(No::Unknown));
    assert!(poems.later().contains("copy 1"));
    assert_eq!(poems.asks_again_in(), Some(60_000), "it asks again");
    home_says(no(No::NotHeld));
    assert!(poems.later().contains("closed"));

    let (mut poems, _) = Started::open(yes(&format!("#1/3~{}", NOW + 90)));
    home_says(no(No::Unknown));
    let shows = poems.later();
    assert!(shows.contains("Nothing is lost"), "{shows}");
    // At the start nobody has checked yet, so an owner waits too.
    let (_, shows) = Started::open(no(No::Unknown));
    assert!(shows.contains("Nothing is lost"), "{shows}");
}

#[test]
fn a_start_without_a_person_or_an_edition_opens_nothing() {
    home_says(yes("#1/3"));
    let mut poems = Started::new();
    poems.host.identity.principal = None;
    assert!(poems.event(Event::Opened).contains("does not fit"));
    for manifest in ["", "{}", r#"{"access": {"chain": "a"}}"#] {
        assert_eq!(item_of(manifest), None, "{manifest}");
    }
    assert_eq!(item_of(Home::MANIFEST).as_deref(), Some(ITEM));
}

#[test]
fn the_words_on_a_cover_stay_plain() {
    for cover in [Cover::Asking, Cover::NotHeld, Cover::Unknown, Cover::Wrong] {
        let mut poems = Started::new();
        poems.app.close(cover);
        let page = poems.app.screen().unwrap();
        let button = page
            .blocks()
            .iter()
            .any(|it| matches!(it, Block::Button(_)));
        assert_eq!(button, cover != Cover::Asking);
        let shows = poems.shows();
        for word in ["Internet", "network", "Carrier", "DID", "proof", "token"] {
            assert!(!shows.contains(word), "{shows}");
        }
    }
}
