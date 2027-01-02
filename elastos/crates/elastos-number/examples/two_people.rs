//! The life of an Elastos Number, played with everything but a connection:
//! `cargo run -p elastos-number --example two_people`
//!
//! Alice keeps the book. Bob takes a number, gets a second device, moves to a
//! new one and gives the number back. Alice calls him by the number each time.
//! The checks are the ones that Home runs. The Profiles here are small ones.

use ed25519_dalek::SigningKey;
use elastos_number::{
    read_card, read_found, Answer, Ask, Book, ElastosNumber, LocalIssuer, NumberAddress, Profile,
    Refused, Said, Signed, HERE_SECS,
};
use serde_json::Value;

mod plain_profile;
use plain_profile::{id, sign};

const CONNECTION: &str = "built-in";

struct Story {
    book: Book,
    issuer_key: SigningKey,
    now: u64,
}

impl Story {
    /// One question to the book, as Home sends it: signed by the device, with
    /// the Profile that names it.
    fn ask(&mut self, device: &SigningKey, profile: &Value, ask: Ask) -> Result<Answer, Refused> {
        self.now += 60;
        let person = plain_profile::read(profile)
            .ok_or(Refused::Unreadable)?
            .person;
        let said = Said::new(device, profile.clone(), &person, CONNECTION, self.now, ask);
        let mut seed = self.now;
        let random = move |bytes: &mut [u8]| {
            // A story is the same each time. Home takes the system's random bytes.
            for byte in bytes {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                *byte = (seed >> 33) as u8;
            }
        };
        let mut issuer = LocalIssuer::new(self.issuer_key.clone(), random);
        let source = id(device);
        self.book.answer(
            &said,
            Some(&source),
            &plain_profile::read,
            &mut issuer,
            self.now,
        )
    }

    /// What an app's `elastos://messaging:…` leads to.
    fn call(&mut self, from: &SigningKey, profile: &Value, to: &str) -> String {
        let address = match NumberAddress::read(to) {
            Some(Ok(address)) => address,
            Some(Err(why)) => return format!("not sent: {why}"),
            None => return "not sent: this is no number".into(),
        };
        let number = address.number.clone();
        let issuer = id(&self.issuer_key);
        let found = self
            .ask(
                from,
                profile,
                Ask::Find {
                    number: number.clone(),
                },
            )
            .and_then(|answer| {
                read_found(
                    &answer,
                    &number,
                    CONNECTION,
                    &issuer,
                    &plain_profile::read,
                    self.now,
                )
            });
        match found {
            Ok(found) => {
                let name = found.name.unwrap_or_else(|| "somebody".into());
                let devices: Vec<_> = found.devices.iter().map(|it| short(it)).collect();
                match devices.is_empty() {
                    true => format!(
                        "{name} has this number, and no device of theirs says that it is here"
                    ),
                    false => format!("rings {name} at {}", devices.join(" and ")),
                }
            }
            Err(why) => format!("not sent: {why}"),
        }
    }

    fn here(&mut self, device: &SigningKey, profile: &Value, number: &ElastosNumber, turn: u64) {
        let until = self.now + HERE_SECS;
        let told = self.ask(
            device,
            profile,
            Ask::Here {
                number: number.clone(),
                until,
                turn,
            },
        );
        println!(
            "  {} says: here{}",
            short(&id(device)),
            match told {
                Ok(_) => String::new(),
                Err(why) => format!(". The book refuses: {why}"),
            }
        );
    }
}

fn short(device: &str) -> String {
    format!("device …{}", &device[device.len() - 4..])
}

fn main() {
    let key = |seed: u8| SigningKey::from_bytes(&[seed; 32]);
    let (alice, bob) = (key(1), key(2));
    let (alices, laptop, tablet, new_laptop) = (key(11), key(12), key(13), key(14));
    let mut story = Story {
        book: Book::new(CONNECTION),
        issuer_key: alices.clone(),
        now: 1_800_000_000,
    };
    let alice_now = sign(&alice, "Alice", 1, &[&alices]);
    let bob_now = sign(&bob, "Bob", 1, &[&laptop]);

    println!("Bob asks for a number.");
    let taken = story.ask(
        &laptop,
        &bob_now,
        Ask::Take {
            digits: 8,
            again: None,
            turn: 0,
        },
    );
    let Ok(Answer::Card(card)) = taken else {
        panic!("no number: {taken:?}");
    };
    let card = read_card(&card, CONNECTION, &id(&alices), story.now).expect("a good card");
    let number = card.number;
    let to = format!("elastos://messaging:{number}");
    println!(
        "  It is {number}. The issuer is a stand-in: {}.",
        card.stand_in
    );

    println!("Alice's app sends to {to}");
    println!("  {}", story.call(&alices, &alice_now, &to));
    story.here(&laptop, &bob_now, &number, 1);
    println!("  {}", story.call(&alices, &alice_now, &to));

    println!("Alice's app swaps two digits.");
    let mut digits: Vec<char> = number.digits().chars().collect();
    let at = (0..7).find(|at| digits[*at] != digits[at + 1]).unwrap_or(0);
    digits.swap(at, at + 1);
    let wrong: String = digits.iter().collect();
    let wrong = format!("elastos://messaging:{}-{}", &wrong[..4], &wrong[4..]);
    println!("  {wrong}: {}", story.call(&alices, &alice_now, &wrong));

    println!("Bob gets a second device.");
    let two = sign(&bob, "Bob", 2, &[&laptop, &tablet]);
    story.here(&laptop, &two, &number, 1);
    story.here(&tablet, &two, &number, 1);
    println!("  {}", story.call(&alices, &alice_now, &to));

    println!("Bob moves to one new laptop. The number stays.");
    let moved = sign(&bob, "Bob", 3, &[&new_laptop]);
    story.here(&new_laptop, &moved, &number, 1);
    story.here(&laptop, &two, &number, 1);
    println!("  {}", story.call(&alices, &alice_now, &to));

    println!("Bob gives the number back.");
    let back = Ask::GiveBack {
        number: number.clone(),
        turn: 1,
    };
    story.ask(&new_laptop, &moved, back).expect("given back");
    println!("  {}", story.call(&alices, &alice_now, &to));
    println!("Alice would like to have it now.");
    let wish = Ask::Take {
        digits: 8,
        again: Some(number.clone()),
        turn: 2,
    };
    println!(
        "  {}",
        story
            .ask(&alices, &alice_now, wish)
            .expect_err("it is Bob's")
    );
    println!("Bob takes it again.");
    let wish = Ask::Take {
        digits: 8,
        again: Some(number.clone()),
        turn: 2,
    };
    story
        .ask(&new_laptop, &moved, wish)
        .expect("it rested for Bob");
    story.here(&new_laptop, &moved, &number, 3);
    println!("  {}", story.call(&alices, &alice_now, &to));
}
