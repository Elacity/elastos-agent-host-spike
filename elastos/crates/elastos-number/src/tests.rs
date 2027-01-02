use std::cell::Cell;

use ed25519_dalek::SigningKey;
use serde_json::{json, Value};

use super::plain_profile::{self, id, sign};
use super::*;

const LINE: &str = "built-in";
const NOW: u64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn number(text: &str) -> ElastosNumber {
    ElastosNumber::exact(text).unwrap()
}

/// Random bytes that are the same in every run.
fn dice(mut seed: u64) -> impl FnMut(&mut [u8]) {
    move |bytes| {
        for byte in bytes {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *byte = (seed >> 33) as u8;
        }
    }
}

struct Desk {
    book: Book,
    issuer: SigningKey,
    seed: Cell<u64>,
}

/// A person with the device that they use and the Profile that names it.
#[derive(Clone)]
struct Someone {
    device: SigningKey,
    profile: Value,
}

impl Someone {
    fn new(person: u8, revision: u64, device: u8, all: &[u8]) -> Self {
        let devices: Vec<_> = all.iter().map(|seed| key(*seed)).collect();
        let devices: Vec<_> = devices.iter().collect();
        Self {
            device: key(device),
            profile: sign(&key(person), "Somebody", revision, &devices),
        }
    }

    fn says(&self, at: u64, ask: Ask) -> Said {
        let person = plain_profile::read(&self.profile).unwrap().person;
        Said::new(&self.device, self.profile.clone(), &person, LINE, at, ask)
    }
}

impl Desk {
    fn new() -> Self {
        Self {
            book: Book::new(LINE),
            issuer: key(99),
            seed: Cell::new(1),
        }
    }

    fn hand_in(&mut self, said: &Said, now: u64) -> Result<Answer, Refused> {
        self.seed.set(self.seed.get() + 1);
        let mut issuer = LocalIssuer::new(self.issuer.clone(), dice(self.seed.get()));
        let source = said.device().to_string();
        let read = &plain_profile::read;
        self.book
            .answer(said, Some(&source), read, &mut issuer, now)
    }

    fn ask(&mut self, who: &Someone, now: u64, ask: Ask) -> Result<Answer, Refused> {
        self.hand_in(&who.says(now, ask), now)
    }

    fn take(&mut self, who: &Someone, now: u64) -> Result<ElastosNumber, Refused> {
        let taken = self.ask(
            who,
            now,
            Ask::Take {
                digits: 8,
                again: None,
                turn: 0,
            },
        )?;
        Ok(self.card(&taken, now).number)
    }

    fn card(&self, answer: &Answer, now: u64) -> Card {
        let Answer::Card(card) = answer else {
            panic!("no card: {answer:?}");
        };
        read_card(card, LINE, &id(&self.issuer), now).expect("a card of this issuer")
    }

    /// "I am here", of a device that knows the first turn of the number.
    fn here(&mut self, who: &Someone, now: u64, it: &ElastosNumber) -> Result<Answer, Refused> {
        self.here_at(who, now, it, 1)
    }

    fn here_at(
        &mut self,
        who: &Someone,
        now: u64,
        it: &ElastosNumber,
        turn: u64,
    ) -> Result<Answer, Refused> {
        let until = now + HERE_SECS;
        let number = it.clone();
        self.ask(
            who,
            now,
            Ask::Here {
                number,
                until,
                turn,
            },
        )
    }

    fn find(&mut self, who: &Someone, now: u64, it: &ElastosNumber) -> Result<Found, Refused> {
        let answer = self.ask(who, now, Ask::Find { number: it.clone() })?;
        self.believed(&answer, now, it)
    }

    fn believed(&self, answer: &Answer, now: u64, it: &ElastosNumber) -> Result<Found, Refused> {
        let read = &plain_profile::read;
        read_found(answer, it, LINE, &id(&self.issuer), read, now)
    }
}

/// An answer with these papers, of a number that nobody passed on.
fn found_of(card: Signed, here: Vec<Said>) -> Answer {
    Answer::Found {
        card,
        here,
        passed: Vec::new(),
        offered: false,
    }
}

/// Falsifiers: change one digit of `TABLE`, or let `from_digits` accept any
/// last digit.
#[test]
fn one_wrong_digit_and_two_swapped_neighbours_are_always_noticed() {
    let mut looked_at = 0;
    for (length, step) in [(7usize, 7_919u64), (11, 79_190_321)] {
        for at in 0..1_200 {
            let good = ElastosNumber::with_check_digit(&format!("{:0length$}", at * step)).unwrap();
            let digits = good.digits().as_bytes().to_vec();
            assert_eq!(ElastosNumber::typed(good.digits()).unwrap(), good);
            let mistyped = |digits: &[u8]| {
                let typed = ElastosNumber::typed(std::str::from_utf8(digits).unwrap());
                assert_eq!(typed, Err(BadNumber::Mistyped), "{good}");
            };
            for place in 0..digits.len() {
                for other in (b'0'..=b'9').filter(|other| *other != digits[place]) {
                    let mut wrong = digits.clone();
                    wrong[place] = other;
                    mistyped(&wrong);
                    looked_at += 1;
                }
                if place > 0 && digits[place] != digits[place - 1] {
                    let mut wrong = digits.clone();
                    wrong.swap(place, place - 1);
                    mistyped(&wrong);
                    looked_at += 1;
                }
            }
        }
    }
    assert!(looked_at > 200_000, "{looked_at}");
}

#[test]
fn a_number_has_one_spelling_and_a_person_may_type_it_freely() {
    let it = number("1234-5678");
    assert_eq!(number("1234-5678-9012").digits(), "123456789012");
    for typed in ["12345678", " 1234 5678 ", "1234-5678", "12-34-56-78"] {
        assert_eq!(ElastosNumber::typed(typed), Ok(it.clone()));
    }
    for (text, why) in [
        ("12345678", BadNumber::Spelling),
        ("1234 5678", BadNumber::Spelling),
        ("1234-5679", BadNumber::Mistyped),
        ("0000-1235-5678", BadNumber::Mistyped),
        ("1234-567", BadNumber::Length),
        ("1234-5678-9", BadNumber::Length),
        ("", BadNumber::Letters),
        ("1234-567x", BadNumber::Letters),
        ("١٢٣٤-٥٦٧٨", BadNumber::Letters),
    ] {
        assert_eq!(ElastosNumber::exact(text), Err(why), "{text}");
    }
    assert_eq!(json!(it), json!("1234-5678"));
    assert!(serde_json::from_value::<ElastosNumber>(json!("12345678")).is_err());

    let address = NumberAddress::read("elastos://messaging:1234-5678")
        .unwrap()
        .unwrap();
    assert_eq!(
        (address.service.as_str(), &address.number),
        ("messaging", &it)
    );
    assert_eq!(address.to_string(), "elastos://messaging:1234-5678");
    let bad = NumberAddress::read("elastos://messaging:1234-5687").unwrap();
    assert_eq!(bad, Err(BadNumber::Mistyped));
    for other in [
        "did:key:z6Mk",
        "elastos://messaging/inbox",
        "elastos://Messaging:1234-5678",
        "elastos://:1234-5678",
        "1234-5678",
    ] {
        assert_eq!(NumberAddress::read(other), None, "{other}");
    }
}

/// Falsifiers: let `find` answer with the number of whoever asks last; give a
/// resting number to somebody else.
#[test]
fn a_number_stays_with_its_person_also_after_it_was_given_back() {
    let mut desk = Desk::new();
    let (alice, bob) = (Someone::new(1, 1, 11, &[11]), Someone::new(2, 1, 12, &[12]));
    let bobs = desk.take(&bob, NOW).unwrap();
    let alices = desk.take(&alice, NOW).unwrap();
    assert_ne!(bobs, alices);
    // Asking again gives the same number, not a second one.
    assert_eq!(desk.take(&bob, NOW + 1).unwrap(), bobs);
    let found = desk.find(&alice, NOW + 1, &bobs).unwrap();
    assert_eq!((found.person, found.stand_in), (id(&key(2)), true));
    assert!(found.devices.is_empty());

    let give = |it: &ElastosNumber| Ask::GiveBack {
        number: it.clone(),
        turn: 1,
    };
    assert_eq!(
        desk.ask(&alice, NOW + 2, give(&bobs)),
        Err(Refused::NotYours)
    );
    assert_eq!(desk.ask(&bob, NOW + 2, give(&bobs)), Ok(Answer::Done {}));
    assert_eq!(desk.find(&alice, NOW + 3, &bobs), Err(Refused::GivenBack));
    assert_eq!(desk.here(&bob, NOW + 3, &bobs), Err(Refused::GivenBack));
    let wish = |it: &ElastosNumber| Ask::Take {
        digits: 8,
        again: Some(it.clone()),
        turn: 2,
    };
    assert_eq!(
        desk.ask(&alice, NOW + 3, wish(&bobs)),
        Err(Refused::HasNumber)
    );
    let carol = Someone::new(3, 1, 13, &[13]);
    assert_eq!(
        desk.ask(&carol, NOW + 3, wish(&bobs)),
        Err(Refused::NotYours)
    );

    let again = desk.ask(&bob, NOW + 4, wish(&bobs)).unwrap();
    assert_eq!(desk.card(&again, NOW + 4).number, bobs);
    assert_eq!(
        desk.find(&alice, NOW + 5, &bobs).unwrap().person,
        id(&key(2))
    );
    let nobodys = number("1234-5678");
    assert_eq!(desk.find(&alice, NOW + 5, &nobodys), Err(Refused::Unknown));

    // Without a word from its owner a number stops after a year. It is still
    // theirs: the next "here" brings it back.
    let later = NOW + 5 + CARD_SECS;
    assert_eq!(desk.find(&alice, later, &bobs), Err(Refused::GivenBack));
    desk.here_at(&bob, later, &bobs, 3).unwrap();
    assert_eq!(
        desk.find(&alice, later, &bobs).unwrap().devices,
        [id(&key(12))]
    );
}

/// Falsifiers: drop the revision check in `own`, and the old device speaks for
/// the person again; in `read_found`, drop `retain`, and a book that kept the
/// old word leads the call to the old device.
#[test]
fn a_call_follows_the_person_to_a_new_device_and_rings_all_of_them() {
    let mut desk = Desk::new();
    let alice = Someone::new(1, 1, 11, &[11]);
    let laptop = Someone::new(2, 1, 12, &[12]);
    let bobs = desk.take(&laptop, NOW).unwrap();
    desk.here(&laptop, NOW, &bobs).unwrap();
    assert_eq!(
        desk.find(&alice, NOW, &bobs).unwrap().devices,
        [id(&key(12))]
    );
    let old = desk
        .ask(
            &alice,
            NOW,
            Ask::Find {
                number: bobs.clone(),
            },
        )
        .unwrap();

    let both = |device| Someone::new(2, 2, device, &[12, 13]);
    desk.here(&both(13), NOW + 1, &bobs).unwrap();
    // The laptop has not heard of the new Profile yet.
    assert_eq!(desk.here(&laptop, NOW + 2, &bobs), Err(Refused::OldDevice));
    desk.here(&both(12), NOW + 3, &bobs).unwrap();
    let found = desk.find(&alice, NOW + 3, &bobs).unwrap();
    assert_eq!(found.devices, [id(&key(12)), id(&key(13))]);
    assert_eq!(found.order, (0, 0, 2));

    let moved = Someone::new(2, 3, 14, &[14]);
    desk.here(&moved, NOW + 4, &bobs).unwrap();
    for gone in [both(12), both(13), laptop.clone()] {
        assert_eq!(desk.here(&gone, NOW + 5, &bobs), Err(Refused::OldDevice));
        let back = Ask::GiveBack {
            number: bobs.clone(),
            turn: 1,
        };
        assert_eq!(desk.ask(&gone, NOW + 5, back), Err(Refused::OldDevice));
    }
    let new = desk
        .ask(
            &alice,
            NOW + 5,
            Ask::Find {
                number: bobs.clone(),
            },
        )
        .unwrap();
    assert_eq!(
        desk.believed(&new, NOW + 5, &bobs).unwrap().devices,
        [id(&key(14))]
    );

    // A keeper who hands out the old word beside the new one gains nothing.
    let (Answer::Found { card, here, .. }, Answer::Found { here: olds, .. }) = (new, old) else {
        panic!("not found");
    };
    let here = olds.into_iter().chain(here).collect();
    let mixed = found_of(card, here);
    assert_eq!(
        desk.believed(&mixed, NOW + 5, &bobs).unwrap().devices,
        [id(&key(14))]
    );
}

/// Falsifiers: drop any one of the conditions in `read_card` or `read_found`.
#[test]
fn the_asking_home_believes_only_what_the_issuer_and_the_person_signed() {
    let mut desk = Desk::new();
    let alice = Someone::new(1, 1, 11, &[11]);
    let bob = Someone::new(2, 1, 12, &[12]);
    let bobs = desk.take(&bob, NOW).unwrap();
    let alices = desk.take(&alice, NOW).unwrap();
    desk.here(&bob, NOW, &bobs).unwrap();
    desk.here(&alice, NOW, &alices).unwrap();
    let mut find = |it: &ElastosNumber| {
        let answer = desk.ask(&alice, NOW, Ask::Find { number: it.clone() });
        let Ok(Answer::Found { card, here, .. }) = answer else {
            panic!("not found");
        };
        (card, here)
    };
    let (card, here) = find(&bobs);
    let (alices_card, alices_here) = find(&alices);
    let believed = |card: &Signed, here: &[Said], now| {
        let (card, here) = (card.clone(), here.to_vec());
        desk.believed(&found_of(card, here), now, &bobs)
    };
    let good = believed(&card, &here, NOW).unwrap();
    assert_eq!((good.devices.len(), good.until), (1, NOW + HERE_SECS));

    // The card: of another issuer, of another number, changed, or too old.
    let mut changed = card.clone();
    changed.text = changed.text.replace(&id(&key(2)), &id(&key(1)));
    let another = read_card(&card, LINE, &id(&key(99)), NOW)
        .unwrap()
        .sign(&key(98));
    for bad in [&changed, &another, &alices_card] {
        assert_eq!(believed(bad, &here, NOW), Err(Refused::NoAnswer));
    }
    assert_eq!(
        believed(&card, &here, NOW + CARD_SECS),
        Err(Refused::NoAnswer)
    );
    let elsewhere = plain_profile::read;
    let answer = found_of(card.clone(), here.clone());
    let other = read_found(&answer, &bobs, "another", &id(&key(99)), &elsewhere, NOW);
    assert_eq!(other, Err(Refused::NoAnswer));

    // The devices: a word about another number, one of another person, one of
    // a device that the Profile does not name, another ask, one that is over.
    let until = NOW + HERE_SECS;
    let at_home = |number: &ElastosNumber, until| Ask::Here {
        number: number.clone(),
        until,
        turn: 1,
    };
    let stranger = Someone {
        device: key(66),
        ..bob.clone()
    };
    let mallory = Someone::new(6, 9, 66, &[66]);
    let elsewhere = Said::new(
        &bob.device,
        bob.profile.clone(),
        &id(&key(2)),
        "another",
        NOW,
        at_home(&bobs, until),
    );
    let far = bob.says(NOW, at_home(&bobs, until + 1));
    let future = bob.says(NOW + ASK_WINDOW_SECS + 1, at_home(&bobs, until));
    for bad in [
        bob.says(NOW, at_home(&alices, until)),
        stranger.says(NOW, at_home(&bobs, until)),
        mallory.says(NOW, at_home(&bobs, until)),
        bob.says(
            NOW,
            Ask::Find {
                number: bobs.clone(),
            },
        ),
        bob.says(NOW, at_home(&bobs, NOW)),
        // He knows a later turn of the number than the card.
        bob.says(
            NOW,
            Ask::Here {
                number: bobs.clone(),
                until,
                turn: 2,
            },
        ),
        alices_here[0].clone(),
        elsewhere,
        far,
        future,
    ] {
        let found = believed(&card, std::slice::from_ref(&bad), NOW).unwrap();
        assert!(found.devices.is_empty(), "{bad:?}");
    }
    assert!(believed(&card, &here, until).unwrap().devices.is_empty());
}

/// Falsifiers: drop the comparison with `changed_at`, `last.at` or the window,
/// or the one with `source`; let `Said::read` take a device that the Profile
/// does not name.
#[test]
fn an_old_or_borrowed_word_changes_nothing() {
    let mut desk = Desk::new();
    let bob = Someone::new(2, 1, 12, &[12]);
    let bobs = desk.take(&bob, NOW).unwrap();
    let until = NOW + 5 + HERE_SECS;
    let here = |at| {
        bob.says(
            at,
            Ask::Here {
                number: bobs.clone(),
                until,
                turn: 1,
            },
        )
    };
    let early = here(NOW + 5);
    desk.hand_in(&here(NOW + 6), NOW + 6).unwrap();
    assert_eq!(desk.hand_in(&early, NOW + 7), Err(Refused::Clock));
    let give_back = bob.says(
        NOW + 8,
        Ask::GiveBack {
            number: bobs.clone(),
            turn: 1,
        },
    );
    desk.hand_in(&give_back, NOW + 8).unwrap();
    let again = Ask::Take {
        digits: 8,
        again: Some(bobs.clone()),
        turn: 2,
    };
    desk.ask(&bob, NOW + 10, again).unwrap();
    // Both were true once. Bob has taken the number again since.
    for old in [&give_back, &early] {
        assert_eq!(desk.hand_in(old, NOW + 11), Err(Refused::Older));
    }
    for now in [NOW + 20 + ASK_WINDOW_SECS + 1, NOW + 19 - ASK_WINDOW_SECS] {
        assert_eq!(desk.hand_in(&here(NOW + 20), now), Err(Refused::Clock));
    }
    // Somebody else's device hands it in.
    let mut issuer = LocalIssuer::new(key(99), dice(5));
    let (said, other) = (here(NOW + 20), id(&key(11)));
    let read = &plain_profile::read;
    let handed = desk
        .book
        .answer(&said, Some(&other), read, &mut issuer, NOW + 20);
    assert_eq!(handed, Err(Refused::Unreadable));
    // Everybody can read Bob's Profile. It speaks only for a device that it names.
    let stranger = Someone {
        device: key(66),
        ..bob.clone()
    };
    for ask in [
        Ask::GiveBack {
            number: bobs.clone(),
            turn: 3,
        },
        Ask::Here {
            number: bobs.clone(),
            until,
            turn: 3,
        },
        Ask::Take {
            digits: 8,
            again: None,
            turn: 0,
        },
        Ask::Pass {
            number: bobs.clone(),
            to: id(&key(66)),
            turn: 3,
        },
    ] {
        assert_eq!(desk.ask(&stranger, NOW + 20, ask), Err(Refused::Unreadable));
    }
    // It is about the numbers of another connection.
    let person = id(&key(2));
    let ask = Ask::Find {
        number: bobs.clone(),
    };
    let said = Said::new(
        &key(12),
        bob.profile.clone(),
        &person,
        "another",
        NOW + 20,
        ask,
    );
    assert_eq!(desk.hand_in(&said, NOW + 20), Err(Refused::Unreadable));
}

/// Falsifiers: drop `held_back` from `choose`; drop `free`; drop the limit.
#[test]
fn the_stand_in_draws_free_numbers_and_keeps_the_easy_ones() {
    for kept in ["1234-5678", "1234-5678-9012"] {
        assert!(held_back(&number(kept)));
    }
    for (chosen, kept) in [
        ("0000123", true),
        ("7777777", true),
        ("5656565", true),
        ("9876543", true),
        ("4711471", true),
        ("12341234123", true),
        ("2718281", false),
        ("31415926535", false),
    ] {
        let number = ElastosNumber::with_check_digit(chosen).unwrap();
        assert_eq!(held_back(&number), kept, "{number}");
    }

    // The first throws make 1234-5678, then a number that is taken.
    let mut throws = vec![
        *b"\x01\x02\x03\x04\x05\x06\x07",
        *b"\x02\x07\x01\x08\x02\x08\x01",
        *b"\x03\x01\x04\x01\x05\x09\x02",
    ]
    .into_iter();
    let mut issuer = LocalIssuer::new(key(99), move |bytes: &mut [u8]| {
        bytes[..7].copy_from_slice(&throws.next().expect("a third number"));
    });
    let taken = ElastosNumber::with_check_digit("2718281").unwrap();
    let drawn = issuer.choose(8, &|number| *number != taken).unwrap();
    assert!(drawn.digits().starts_with("3141592"), "{drawn}");
    assert!(issuer.stands_in());

    let mut desk = Desk::new();
    let bob = Someone::new(2, 1, 12, &[12]);
    let mut had = Vec::new();
    for at in 0..3 {
        let now = NOW + at * 2;
        let number = desk.take(&bob, now).unwrap();
        assert!(!had.contains(&number));
        desk.ask(
            &bob,
            now + 1,
            Ask::GiveBack {
                number: number.clone(),
                turn: 1,
            },
        )
        .unwrap();
        had.push(number);
    }
    assert_eq!(desk.take(&bob, NOW + 9), Err(Refused::TooMany));
    let again = Ask::Take {
        digits: 8,
        again: Some(had[0].clone()),
        turn: 2,
    };
    assert!(desk.ask(&bob, NOW + 9, again).is_ok());
    let long = Ask::Take {
        digits: 12,
        again: None,
        turn: 0,
    };
    let long = desk.ask(&Someone::new(3, 1, 13, &[13]), NOW, long).unwrap();
    assert_eq!(desk.card(&long, NOW).number.digits().len(), 12);
    let odd = Ask::Take {
        digits: 10,
        again: None,
        turn: 0,
    };
    let odd = desk.ask(&Someone::new(4, 1, 14, &[14]), NOW, odd);
    assert_eq!(odd, Err(Refused::Unreadable));
}

#[test]
fn answers_and_the_book_survive_the_way_and_the_disk() {
    let mut desk = Desk::new();
    let bob = Someone::new(2, 1, 12, &[12]);
    let bobs = desk.take(&bob, NOW).unwrap();
    desk.here(&bob, NOW, &bobs).unwrap();
    let find = Ask::Find {
        number: bobs.clone(),
    };
    for answer in [
        desk.ask(&bob, NOW, find.clone()),
        Ok(Answer::Done {}),
        Err(Refused::GivenBack),
    ] {
        let wire = serde_json::to_vec(&to_wire(&answer)).unwrap();
        assert_eq!(from_wire(&serde_json::from_slice(&wire).unwrap()), answer);
    }
    for strange in [
        json!(null),
        json!({"status": "ok"}),
        json!({"status": "error", "code": "new"}),
    ] {
        assert_eq!(from_wire(&strange), Err(Refused::NoAnswer));
    }
    let kept = serde_json::to_vec(&desk.book).unwrap();
    desk.book = serde_json::from_slice(&kept).unwrap();
    assert!(desk.book.is_for(LINE) && !desk.book.is_for("another"));
    assert_eq!(desk.find(&bob, NOW, &bobs).unwrap().devices, [id(&key(12))]);
}

/// Two numbers of one book never look alike, whoever issues them.
/// Falsifiers: return `false` from `looks_like`; drop `.filter(free)` in `take`.
#[test]
fn no_number_of_a_book_can_be_taken_for_another() {
    let of = |digits: &str| ElastosNumber::with_check_digit(digits).unwrap();
    let bobs = of("2718281");
    // One digit differs, and with it the check digit.
    let near = of("2718291");
    let turned = |number: &ElastosNumber| {
        let digits = number.digits();
        let turned = format!("{}{}", &digits[4..], &digits[..4]);
        ElastosNumber::typed(&turned).ok()
    };
    let (other, swapped) = (2_718_281..)
        .find_map(|digits| {
            let one = of(&digits.to_string());
            let swapped = turned(&one)?;
            (one != swapped).then_some((one, swapped))
        })
        .unwrap();
    let long = |starts: &str| of(&format!("{starts}314"));
    for (one, two, alike) in [
        (&bobs, &bobs, true),
        (&bobs, &near, true),
        (&other, &swapped, true),
        (&bobs, &long(bobs.digits()), true),
        (&bobs, &long("31415926"), false),
        (&bobs, &of("9142857"), false),
    ] {
        assert_eq!(one.looks_like(two), alike, "{one} {two}");
        assert_eq!(two.looks_like(one), alike, "{two} {one}");
    }

    /// An issuer that gives out the same numbers again and again.
    struct Careless(SigningKey, Vec<ElastosNumber>);
    impl Issuer for Careless {
        fn stands_in(&self) -> bool {
            true
        }
        fn choose(&mut self, _: u8, _: &dyn Fn(&ElastosNumber) -> bool) -> Option<ElastosNumber> {
            self.1.pop()
        }
        fn sign(&self, card: &Card) -> Signed {
            card.sign(&self.0)
        }
    }
    let mut book = Book::new(LINE);
    let good = of("9142857");
    let mut issuer = Careless(
        key(99),
        vec![good.clone(), long("31415926"), near, bobs.clone(), bobs],
    );
    let taken = [2, 3, 4, 5, 6].map(|person| {
        let who = Someone::new(person, 1, person + 10, &[person + 10]);
        let ask = Ask::Take {
            digits: 8,
            again: None,
            turn: 0,
        };
        let said = who.says(NOW, ask);
        let answer = book.answer(&said, None, &plain_profile::read, &mut issuer, NOW);
        answer.map(|_| ())
    });
    let full = Err(Refused::Full);
    assert_eq!(taken, [Ok(()), full, full, full, Ok(())]);
}

/// Bob passes his number on to Carol. Falsifiers: let `Found::follows` compare
/// no turns, no persons, or skip the chain; let it believe a new number without
/// a device; let `take` give an offered number to anybody; keep the offer in
/// `change`.
#[test]
fn a_number_changes_its_person_only_by_the_word_of_the_one_who_had_it() {
    let mut desk = Desk::new();
    let [alice, bob, carol, dave] = [1, 2, 3, 4].map(|n| Someone::new(n, 1, n + 10, &[n + 10]));
    let person = |n: u8| id(&key(n));
    let bobs = desk.take(&bob, NOW).unwrap();

    // Nobody has said that it is theirs, so a new caller does not believe it.
    let unsaid = desk.find(&alice, NOW, &bobs).unwrap();
    assert_eq!(unsaid.follows(None), Err(Refused::Unsaid));
    desk.here(&bob, NOW, &bobs).unwrap();
    let first = desk.find(&alice, NOW, &bobs).unwrap();
    let known = first.follows(None).unwrap();
    assert_eq!((known.person.clone(), known.turn), (person(2), 1));
    // Once she knows him, she still does while he is away.
    assert_eq!(unsaid.follows(Some(&known)), Ok(known.clone()));

    let pass = |to: u8, turn| Ask::Pass {
        number: bobs.clone(),
        to: person(to),
        turn,
    };
    let take = |turn| Ask::Take {
        digits: 8,
        again: Some(bobs.clone()),
        turn,
    };
    assert_eq!(
        desk.ask(&carol, NOW + 1, take(1)),
        Err(Refused::NotYours),
        "nobody offered it"
    );
    assert_eq!(
        desk.ask(&dave, NOW + 1, pass(4, 1)),
        Err(Refused::NotYours),
        "it is not his to offer"
    );
    // Offered, taken back, and offered again. It is Bob's all the time.
    let offer = bob.says(NOW + 2, pass(3, 1));
    desk.hand_in(&offer, NOW + 2).unwrap();
    assert!(desk.find(&carol, NOW + 2, &bobs).unwrap().offered);
    assert!(!desk.find(&dave, NOW + 2, &bobs).unwrap().offered);
    desk.ask(&bob, NOW + 3, pass(2, 2)).unwrap();
    assert_eq!(desk.hand_in(&offer, NOW + 4), Err(Refused::Older));
    assert_eq!(
        desk.ask(&carol, NOW + 4, take(3)),
        Err(Refused::NotYours),
        "he took the offer back"
    );
    desk.ask(&bob, NOW + 5, pass(3, 3)).unwrap();
    assert_eq!(desk.ask(&dave, NOW + 5, take(4)), Err(Refused::NotYours));
    assert_eq!(desk.ask(&carol, NOW + 5, take(3)), Err(Refused::Older));
    assert_eq!(desk.find(&alice, NOW + 5, &bobs).unwrap().person, person(2));

    desk.ask(&carol, NOW + 6, take(4)).unwrap();
    assert_eq!(
        desk.here_at(&bob, NOW + 6, &bobs, 4),
        Err(Refused::NotYours)
    );
    desk.here_at(&carol, NOW + 6, &bobs, 5).unwrap();
    let now_hers = desk.find(&alice, NOW + 6, &bobs).unwrap();
    assert_eq!(now_hers.passed, [(person(2), person(3), 3)]);
    let after = now_hers.follows(Some(&known)).unwrap();
    assert_eq!((after.person.clone(), after.turn), (person(3), 5));

    // The issuer hands out the older card, or one for somebody else.
    assert_eq!(first.follows(Some(&after)), Err(Refused::Older));
    let mut given_away = now_hers.clone();
    given_away.passed.clear();
    assert_eq!(given_away.follows(Some(&known)), Err(Refused::Changed));
    given_away.passed = vec![(person(4), person(3), 3)];
    assert_eq!(given_away.follows(Some(&known)), Err(Refused::Changed));

    // She passes it on too. Alice missed one step, and the chain has both.
    let to_dave = Ask::Pass {
        number: bobs.clone(),
        to: person(4),
        turn: 5,
    };
    desk.ask(&carol, NOW + 7, to_dave).unwrap();
    desk.ask(&dave, NOW + 8, take(6)).unwrap();
    let his = desk.find(&alice, NOW + 8, &bobs).unwrap();
    assert_eq!(his.follows(Some(&known)).unwrap().person, person(4));
    assert_eq!(his.follows(Some(&after)).unwrap().person, person(4));
    let kept = serde_json::to_vec(&desk.book).unwrap();
    desk.book = serde_json::from_slice(&kept).unwrap();
    assert_eq!(desk.find(&alice, NOW + 8, &bobs).unwrap().passed.len(), 2);
}

/// An issuer keeps every word that it ever got, and signs what it likes.
/// Falsifiers: let `Found::follows` skip the turn of a word, the one of the
/// card, or count an offer as if it changed nothing.
#[test]
fn a_word_that_was_taken_back_or_used_passes_no_number_on() {
    let mut desk = Desk::new();
    let [alice, bob, carol] = [1, 2, 3].map(|n| Someone::new(n, 1, n + 10, &[n + 10]));
    let person = |n: u8| id(&key(n));
    let bobs = desk.take(&bob, NOW).unwrap();
    desk.here(&bob, NOW, &bobs).unwrap();
    let pass = |to: u8, turn| Ask::Pass {
        number: bobs.clone(),
        to: person(to),
        turn,
    };
    let take = |turn| Ask::Take {
        digits: 8,
        again: Some(bobs.clone()),
        turn,
    };
    let knows = |desk: &mut Desk| {
        let found = desk.find(&alice, NOW, &bobs).unwrap();
        Known {
            person: found.person,
            turn: found.turn,
        }
    };
    // The lie: Carol's card at this turn, beside words that were signed once.
    let lie = |desk: &Desk, words: &[&Said], turn, known: &Known| {
        let card = Card::new(&bobs, LINE, &person(3), (NOW, NOW + CARD_SECS), true, turn);
        let answer = Answer::Found {
            card: card.sign(&desk.issuer),
            here: Vec::new(),
            passed: words.iter().map(|word| (*word).clone()).collect(),
            offered: false,
        };
        let found = desk.believed(&answer, NOW, &bobs).unwrap();
        found.follows(Some(known)).map(|known| known.person)
    };

    let taken_back = bob.says(NOW, pass(3, 1));
    desk.hand_in(&taken_back, NOW).unwrap();
    desk.ask(&bob, NOW, pass(2, 2)).unwrap();
    let known = knows(&mut desk);
    assert_eq!((known.person.clone(), known.turn), (person(2), 3));
    assert_eq!(
        lie(&desk, &[&taken_back], 4, &known),
        Err(Refused::Changed),
        "he took this word back"
    );

    // He offers it again. Alice looks before Carol takes it, and after.
    let used = bob.says(NOW, pass(3, 3));
    desk.hand_in(&used, NOW).unwrap();
    let offered = knows(&mut desk);
    assert_eq!((offered.person.clone(), offered.turn), (person(2), 4));
    assert_eq!(
        lie(&desk, &[&used], 4, &offered),
        Err(Refused::Changed),
        "nobody can have taken it by this turn"
    );
    desk.ask(&carol, NOW, take(4)).unwrap();
    for known in [&known, &offered] {
        let hers = desk.find(&alice, NOW, &bobs).unwrap();
        assert_eq!(hers.follows(Some(known)).unwrap().person, person(3));
    }

    // It comes back to Bob. The word that led to Carol once does not again.
    let returned = carol.says(NOW, pass(2, 5));
    desk.hand_in(&returned, NOW).unwrap();
    desk.ask(&bob, NOW, take(6)).unwrap();
    let back = desk.find(&alice, NOW, &bobs).unwrap();
    assert_eq!(back.follows(Some(&offered)).unwrap().person, person(2));
    let round = [&used, &returned, &used];
    assert_eq!(
        lie(&desk, &round, 9, &offered),
        Err(Refused::Changed),
        "one word counts once"
    );
    let known = knows(&mut desk);
    assert_eq!((known.person.clone(), known.turn), (person(2), 7));
    assert_eq!(back.follows(Some(&known)), Ok(known.clone()));
    assert_eq!(lie(&desk, &[&used], 8, &known), Err(Refused::Changed));
}

/// A device can know a later turn than a book that was put back. That brings no
/// second number into use. Falsifiers: drop the look at the others in `own`;
/// refuse every number that rests.
#[test]
fn a_person_has_one_number_in_use_whatever_turn_their_device_names() {
    let mut desk = Desk::new();
    let (alice, bob) = (Someone::new(1, 1, 11, &[11]), Someone::new(2, 1, 12, &[12]));
    let give = |it: &ElastosNumber, turn| Ask::GiveBack {
        number: it.clone(),
        turn,
    };
    let first = desk.take(&bob, NOW).unwrap();
    desk.ask(&bob, NOW, give(&first, 1)).unwrap();
    let second = desk.take(&bob, NOW).unwrap();
    let pass = Ask::Pass {
        number: first.clone(),
        to: id(&key(1)),
        turn: 3,
    };
    let here = desk.here_at(&bob, NOW, &first, 3);
    assert_eq!(here, Err(Refused::HasNumber));
    for ask in [give(&first, 3), pass] {
        assert_eq!(desk.ask(&bob, NOW, ask), Err(Refused::HasNumber));
    }
    assert_eq!(desk.find(&alice, NOW, &first), Err(Refused::GivenBack));
    desk.here(&bob, NOW, &second).unwrap();
    assert_eq!(desk.find(&alice, NOW, &second).unwrap().person, id(&key(2)));
    // Somebody else's number is no reason to refuse him.
    desk.take(&alice, NOW).unwrap();
    desk.ask(&bob, NOW, give(&second, 1)).unwrap();
    desk.here_at(&bob, NOW, &first, 3).unwrap();
    assert_eq!(desk.find(&alice, NOW, &first).unwrap().turn, 3);
}

/// A Home that does not name its number may not know the field for its word, and
/// it reads no answer with a field that it does not know. Falsifier: send the
/// field also when it is empty.
#[test]
fn an_answer_without_a_word_has_no_field_for_it() {
    let answer = Ok(Answer::Mine(Box::default()));
    let sent = to_wire(&answer);
    let known = json!({ "card": null, "offered_to": null, "resting": [], "offers": [] });
    assert_eq!(sent["data"], json!({ "mine": known }));
    assert_eq!(from_wire(&sent), answer);
}

/// Any device of a person learns what the others did. Falsifiers: put a resting
/// number into `card`; let `mine` show the offers to others.
#[test]
fn a_person_sees_on_every_device_what_the_book_has_of_them() {
    let mut desk = Desk::new();
    let (bob, carol) = (Someone::new(2, 1, 12, &[12]), Someone::new(3, 1, 13, &[13]));
    let mine = |desk: &mut Desk, who: &Someone| match desk.ask(who, NOW, Ask::Mine { number: None })
    {
        Ok(Answer::Mine(mine)) => *mine,
        other => panic!("{other:?}"),
    };
    assert_eq!(mine(&mut desk, &bob), Mine::default());
    let bobs = desk.take(&bob, NOW).unwrap();
    let number = || bobs.clone();
    let pass = Ask::Pass {
        number: number(),
        to: id(&key(3)),
        turn: 1,
    };
    desk.ask(&bob, NOW, pass).unwrap();
    let his = mine(&mut desk, &bob);
    let card = desk.card(&Answer::Card(his.card.clone().unwrap()), NOW);
    assert_eq!((card.number, card.turn), (number(), 2));
    assert_eq!(his.offered_to, Some(id(&key(3))));
    let offer = Offer {
        number: number(),
        turn: 2,
        from: id(&key(2)),
    };
    let hers = mine(&mut desk, &carol);
    assert_eq!((hers.card, hers.offers), (None, vec![offer]));
    let dave = Someone::new(4, 1, 14, &[14]);
    assert_eq!(mine(&mut desk, &dave), Mine::default());

    let take = Ask::Take {
        digits: 8,
        again: Some(number()),
        turn: 2,
    };
    desk.ask(&carol, NOW, take).unwrap();
    let his = mine(&mut desk, &bob);
    assert_eq!(his, Mine::default());
    // His own word tells his device that it is hers, whatever she does with it.
    let ask = || Ask::Mine {
        number: Some(number()),
    };
    let passed = |desk: &mut Desk, who: &Someone| match desk.ask(who, NOW, ask()) {
        Ok(Answer::Mine(mine)) => mine
            .passed
            .and_then(|word| word.passes(&bobs, LINE, &plain_profile::read)),
        other => panic!("{other:?}"),
    };
    let his_word = Some((id(&key(2)), id(&key(3)), 1));
    assert_eq!(passed(&mut desk, &bob), his_word);
    assert_eq!(passed(&mut desk, &carol), None);

    let back = Ask::GiveBack {
        number: number(),
        turn: 3,
    };
    desk.ask(&carol, NOW, back).unwrap();
    let hers = mine(&mut desk, &carol);
    assert_eq!((hers.card, hers.resting), (None, vec![(number(), 4)]));
    assert_eq!(passed(&mut desk, &bob), his_word);
    assert_eq!(passed(&mut desk, &dave), None, "it is no word of his");
}

/// What the keeper of the book adds to the chain is not signed by the person.
/// Falsifier: take `passed` in `read_found` without `word.read`.
#[test]
fn a_word_that_the_person_did_not_sign_is_no_step_of_the_chain() {
    let mut desk = Desk::new();
    let (alice, bob) = (Someone::new(1, 1, 11, &[11]), Someone::new(2, 1, 12, &[12]));
    let bobs = desk.take(&bob, NOW).unwrap();
    desk.here(&bob, NOW, &bobs).unwrap();
    let find = Ask::Find {
        number: bobs.clone(),
    };
    let Ok(Answer::Found { card, here, .. }) = desk.ask(&alice, NOW, find.clone()) else {
        panic!("not found");
    };
    let to_mallory = Ask::Pass {
        number: bobs.clone(),
        to: id(&key(6)),
        turn: 1,
    };
    let forged = Someone {
        device: key(66),
        ..bob.clone()
    };
    let other_number = Ask::Pass {
        number: number("1234-5678"),
        to: id(&key(6)),
        turn: 1,
    };
    let answer = Answer::Found {
        card,
        here,
        passed: vec![
            forged.says(NOW, to_mallory),
            bob.says(NOW, other_number),
            bob.says(NOW, find),
        ],
        offered: false,
    };
    assert!(desk
        .believed(&answer, NOW, &bobs)
        .unwrap()
        .passed
        .is_empty());
}

/// Falsifiers: compare the revisions alone in `own`; refuse a word because of
/// `changed_at`, or every word that is older than the last one; drop the turn
/// that a device knows and the book does not; leave the key out of the order.
#[test]
fn a_clock_or_a_book_that_was_put_back_takes_no_number_from_its_owner() {
    let day = 24 * 3600;
    let mut desk = Desk::new();
    let bob = Someone::new(2, 5, 12, &[12]);
    let bobs = desk.take(&bob, NOW).unwrap();
    desk.here(&bob, NOW, &bobs).unwrap();
    let copy = serde_json::to_vec(&desk.book).unwrap();

    // Everybody's clock was a day ahead and is right now.
    desk.here(&bob, NOW - day, &bobs).unwrap();
    let back = Ask::GiveBack {
        number: bobs.clone(),
        turn: 1,
    };
    desk.ask(&bob, NOW - day + 1, back).unwrap();
    let again = |turn| Ask::Take {
        digits: 8,
        again: Some(bobs.clone()),
        turn,
    };
    desk.ask(&bob, NOW - day - 5, again(2)).unwrap();
    desk.here_at(&bob, NOW - day - 5, &bobs, 3).unwrap();

    // The keeper puts the book back from its copy, which knows the first turn.
    desk.book = serde_json::from_slice(&copy).unwrap();
    let card = desk.here_at(&bob, NOW, &bobs, 3).unwrap();
    assert_eq!(desk.card(&card, NOW).turn, 3);
    let far = desk.here_at(&bob, NOW, &bobs, u64::MAX);
    assert_eq!(far, Err(Refused::Unreadable));

    // Bob restores his Home from an older Recovery Kit. His Profile goes on
    // from revision 3, and he signed it later than the one of the lost device.
    let restored = sign(&key(2), "Bob", 3, &[&key(14)]);
    let mut text: Value = serde_json::from_str(restored["text"].as_str().unwrap()).unwrap();
    text["signed_at"] = json!(1);
    let restored = Someone {
        device: key(14),
        profile: plain_profile::sign_text(&key(2), &text),
    };
    desk.here_at(&restored, NOW + 1, &bobs, 3).unwrap();
    let alice = Someone::new(1, 1, 11, &[11]);
    let found = desk.find(&alice, NOW + 1, &bobs).unwrap();
    assert_eq!(
        (found.devices, found.order),
        (vec![id(&key(14))], (0, 1, 3))
    );
    let lost = desk.here_at(&bob, NOW + 2, &bobs, 3);
    assert_eq!(lost, Err(Refused::OldDevice));

    // He exchanges his key, because somebody stole it. From then on the thief
    // speaks for him no more, whatever date and revision they sign.
    text["key"] = json!(1);
    let exchanged = Someone {
        device: key(14),
        profile: plain_profile::sign_text(&key(2), &text),
    };
    desk.here_at(&exchanged, NOW + 3, &bobs, 3).unwrap();
    text["key"] = json!(0);
    text["signed_at"] = json!(9);
    text["revision"] = json!(90);
    let stolen = Someone {
        device: key(14),
        profile: plain_profile::sign_text(&key(2), &text),
    };
    let stolen = desk.here_at(&stolen, NOW + 4, &bobs, 3);
    assert_eq!(stolen, Err(Refused::OldDevice));
}

/// A book of the first version has no turns. Its people keep their numbers.
#[test]
fn a_book_without_turns_is_read_on() {
    let mut desk = Desk::new();
    let bob = Someone::new(2, 1, 12, &[12]);
    let bobs = desk.take(&bob, NOW).unwrap();
    let mut kept = serde_json::to_value(&desk.book).unwrap();
    let entry = &mut kept["numbers"][bobs.to_string()];
    for new in ["turn", "signed_at", "offer", "passed"] {
        entry.as_object_mut().unwrap().remove(new).unwrap();
    }
    desk.book = serde_json::from_value(kept).unwrap();
    desk.here_at(&bob, NOW, &bobs, 0).unwrap();
    let back = Ask::GiveBack {
        number: bobs.clone(),
        turn: 0,
    };
    desk.ask(&bob, NOW, back).unwrap();
    let again = Ask::Take {
        digits: 8,
        again: Some(bobs.clone()),
        turn: 1,
    };
    desk.ask(&bob, NOW, again).unwrap();
}

/// One key, a numbering plan and a public record go through the same door.
/// Falsifiers: let `Plan::until` or `Record` say yes without looking; let `of`
/// keep the card's own end; let `Plan::new` take blocks that overlap.
#[test]
fn three_forms_of_issuing_fit_the_same_lookup() {
    let connection = LINE;
    let bob = Someone::new(2, 1, 12, &[12]);
    let mut book = Book::new(connection);
    let phone_company = key(80);
    let mut issuer = LocalIssuer::new(phone_company.clone(), dice(7)).with_block("31");
    let mut ask = |book: &mut Book, ask: Ask| {
        let said = bob.says(NOW, ask);
        book.answer(&said, None, &plain_profile::read, &mut issuer, NOW)
            .unwrap()
    };
    let take = Ask::Take {
        digits: 8,
        again: None,
        turn: 0,
    };
    let Answer::Card(card) = ask(&mut book, take) else {
        panic!("no card");
    };
    let one_key = read_card(&card, connection, &id(&phone_company), NOW).unwrap();
    let bobs = one_key.number.clone();
    assert!(bobs.digits().starts_with("31"), "{bobs}");
    let here = Ask::Here {
        number: bobs.clone(),
        until: NOW + HERE_SECS,
        turn: 1,
    };
    ask(&mut book, here);
    let answer = ask(
        &mut book,
        Ask::Find {
            number: bobs.clone(),
        },
    );
    let look = |authority: &dyn Authority, now| {
        let read = &plain_profile::read;
        read_found(&answer, &bobs, connection, authority, read, now).map(|found| found.person)
    };
    let (yes, no) = (Ok(id(&key(2))), Err(Refused::NoAnswer));
    assert_eq!(look(&id(&phone_company), NOW), yes);
    assert_eq!(look(&id(&key(81)), NOW), no);

    // A plan: the block of this issuer, and the same digits given to another.
    let (keeper, stranger) = (key(90), key(91));
    let block = |starts: &str, issuer: u8| Block {
        starts: starts.into(),
        issuer: id(&key(issuer)),
    };
    let plan = |blocks| Plan::new(blocks).map(|plan| plan.sign(&keeper));
    let good = plan(vec![block("30", 81), block("31", 80)]).unwrap();
    let good = Plan::read(&good, &id(&keeper)).unwrap();
    assert_eq!(look(&good, NOW), yes);
    for other in [vec![block("31", 81)], vec![block("30", 80)], vec![]] {
        assert_eq!(look(&Plan::new(other).unwrap(), NOW), no);
    }
    let false_plan = Plan::new(vec![block("31", 80)]).unwrap().sign(&stranger);
    assert_eq!(Plan::read(&false_plan, &id(&keeper)), None);
    for odd in [["31", "311"], ["31", "31"], ["31", ""], ["31", "3x"]] {
        assert!(plan(odd.map(|starts| block(starts, 80)).into()).is_none());
    }

    // A public record, paid for an hour.
    let recorded = |person: u8, turn, until| {
        Record(move |_: &ElastosNumber| {
            Some(Recorded {
                person: id(&key(person)),
                turn,
                until,
            })
        })
    };
    assert_eq!(look(&recorded(2, 1, NOW + 3600), NOW), yes);
    assert_eq!(look(&recorded(2, 1, NOW + 3600), NOW + 3600), no);
    assert_eq!(look(&recorded(3, 1, NOW + 3600), NOW), no);
    assert_eq!(look(&recorded(2, 2, NOW + 3600), NOW), no);
    assert_eq!(look(&Record(|_: &ElastosNumber| None), NOW), no);
}
