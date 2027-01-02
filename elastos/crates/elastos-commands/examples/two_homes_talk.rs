//! Two Homes on this computer that write, call and stream to each other:
//!
//! ```sh
//! cd elastos && cargo run -p elastos-commands --example two_homes_talk
//! ```
//!
//! Everything goes through Home's own dispatch and the stand-in module. There
//! is no microphone: Ann's side sends a melody that is computed here, in pieces
//! of 20 ms as a microphone would bring them. What Bob hears is written to a
//! sound file that you can play. `docs/COMMAND_SET.md` says what this is.

#[cfg(unix)]
#[tokio::main]
async fn main() {
    show::run().await;
}

#[cfg(not(unix))]
fn main() {
    println!("The stand-in module joins Homes on macOS and Linux only.");
}

#[cfg(unix)]
mod show {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use elastos_commands::{Caller, Limits, Module, People, SameComputer, Switchboard};
    use elastos_common::command_set::{
        Command, CommandError, Event, Frame, MediaCall, Outcome, Reach, Refusal, Service, Track,
        Whom,
    };
    use sha2::{Digest, Sha256};

    const ANN: &str = "did:key:z6MkAnn";
    const BOB: &str = "did:key:z6MkBob";
    const CAT: &str = "did:key:z6MkCat";
    /// Pieces of 20 ms.
    const PIECES: u64 = 200;

    /// Ann and Bob are contacts, and nobody else is. The keys are for show: a
    /// real Home signs with its own key and knows its verified contacts.
    struct Contacts {
        own: &'static str,
    }

    fn signature(person: &str, words: &[u8]) -> String {
        let secret = Sha256::digest(format!("the key of {person}"));
        hex::encode(
            Sha256::new()
                .chain_update(secret)
                .chain_update(words)
                .finalize(),
        )
    }

    impl People for Contacts {
        fn know_each_other(&self, me: &str, other: &str) -> bool {
            me == self.own && other != me && [ANN, BOB].contains(&other)
        }
        fn sign(&self, me: &str, words: &[u8]) -> Option<String> {
            (me == self.own).then(|| signature(me, words))
        }
        fn signed_by(&self, me: &str, other: &str, words: &[u8], signed: &str) -> bool {
            self.know_each_other(me, other) && signature(other, words) == signed
        }
    }

    /// One person's Home with one app that is open in it.
    struct Home {
        board: Switchboard,
        who: Caller,
    }

    impl Home {
        fn start(folder: &Path, person: &'static str) -> Self {
            let people = Arc::new(Contacts { own: person });
            let module: Arc<dyn Module> =
                Arc::new(SameComputer::new(folder.to_path_buf(), people.clone()));
            let modules = Service::ALL.map(|service| (service, module.clone()));
            let limits = Limits {
                ring: Duration::from_secs(2),
                ..Limits::default()
            };
            let board = Switchboard::new(people, modules.into(), limits);
            board.person_here(person);
            let who = Caller {
                person: person.into(),
                app: "talk".into(),
                launch: format!("talk of {person}"),
            };
            Self { board, who }
        }

        async fn ask(&self, right: &Reach, command: Command) -> Result<Outcome, Refusal> {
            self.board.command(&self.who, right, command).await
        }

        async fn does(&self, right: &Reach, command: Command) -> String {
            match self.ask(right, command).await.expect("it is carried out") {
                Outcome::Session(id) | Outcome::Message(id) => id,
                _ => String::new(),
            }
        }

        async fn hears(&self, right: &Reach, finished: &mut u64) -> Event {
            let next = Command::NextEvent {
                finished: *finished,
            };
            match self.ask(right, next).await {
                Ok(Outcome::Event { number, event }) => {
                    *finished = number;
                    event
                }
                other => panic!("no event: {other:?}"),
            }
        }

        async fn sends(&self, right: &Reach, session: &str, frame: Frame) {
            let session = session.to_string();
            let call = MediaCall::Send { session, frame };
            let sent = self.board.media(&self.who, right, call).await;
            sent.expect("a frame goes out");
        }

        async fn receives(&self, right: &Reach, session: &str) -> Frame {
            let session = session.to_string();
            let call = MediaCall::Next { session };
            match self.board.media(&self.who, right, call).await {
                Ok(Outcome::Frame(frame)) => frame,
                other => panic!("no frame: {other:?}"),
            }
        }
    }

    fn me(service: Service) -> Reach {
        let whom = Whom::Me;
        Reach { service, whom }
    }

    fn to(service: Service, person: &str) -> Reach {
        let whom = Whom::Person(person.into());
        Reach { service, whom }
    }

    fn text(to: &str, body: &str) -> Command {
        Command::Send {
            to: to.into(),
            subject: None,
            body: body.into(),
            attachments: Vec::new(),
        }
    }

    fn dial(to: &str) -> Command {
        Command::Dial {
            to: to.into(),
            camera: false,
            microphone: true,
        }
    }

    /// 20 ms of a melody: 16 bits, 8000 samples a second.
    fn melody(position: u64) -> Frame {
        const NOTES: [f64; 8] = [262.0, 330.0, 392.0, 523.0, 392.0, 330.0, 294.0, 262.0];
        let note = NOTES[(position / 25) as usize % NOTES.len()];
        let bytes = (0..160).flat_map(|at| {
            let second = (position * 160 + at) as f64 / 8000.0;
            let value = (second * note * std::f64::consts::TAU).sin() * 9000.0;
            (value as i16).to_le_bytes()
        });
        Frame {
            track: Track::Voice,
            position,
            bytes: bytes.collect(),
        }
    }

    /// A sound file that every player knows.
    fn wav(sound: &[u8]) -> Vec<u8> {
        let mut file = b"RIFF".to_vec();
        file.extend((36 + sound.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        file.extend(8000u32.to_le_bytes());
        file.extend(16000u32.to_le_bytes());
        file.extend(b"\x02\0\x10\0data");
        file.extend((sound.len() as u32).to_le_bytes());
        file.extend(sound);
        file
    }

    pub async fn run() {
        // A private folder: the module takes no other.
        let place = std::env::temp_dir().join(format!("two-homes-{}", std::process::id()));
        let ann = Home::start(&place, ANN);
        let calls_bob = to(Service::Voicecall, BOB);
        println!("Ann's Home runs, and Bob's does not yet.");
        says("Ann calls Bob", ann.ask(&calls_bob, dial(BOB)).await);
        let bob = Home::start(&place, BOB);
        println!("Bob's Home runs now, on the same computer.\n");
        message(&ann, &bob).await;
        call(&ann, &bob, &place).await;
        stream(&ann, &bob).await;
        errors(&ann, &bob).await;
        ann.board.stop().await;
        bob.board.stop().await;
    }

    fn says(what: &str, answer: Result<Outcome, Refusal>) {
        match answer {
            Ok(_) => println!("  {what}: done"),
            Err(Refusal { error, words }) => println!("  {what}: {} ({words})", error.code()),
        }
    }

    async fn message(ann: &Home, bob: &Home) {
        let (writes_bob, reads) = (to(Service::Messaging, BOB), me(Service::Messaging));
        ann.does(&writes_bob, text(BOB, "Shall we talk?")).await;
        let (mut ann_saw, mut bob_saw) = (0, 0);
        if let Event::Received(message) = bob.hears(&reads, &mut bob_saw).await {
            println!("MESSAGE  Bob's app has: {}", message.body);
        }
        let arrived = ann.hears(&writes_bob, &mut ann_saw).await;
        println!("  Ann's app hears: {}", name(&arrived));
        // Bob's app asks for the next one, so it is finished with this one.
        let waits = async { bob.hears(&reads, &mut bob_saw).await };
        let writes_on = async {
            println!(
                "  Ann's app hears: {}",
                name(&ann.hears(&writes_bob, &mut ann_saw).await)
            );
            ann.does(&writes_bob, text(BOB, "I call you.")).await;
        };
        let (next, ()) = tokio::join!(waits, writes_on);
        println!("  Bob's app hears: {}", name(&next));
    }

    async fn call(ann: &Home, bob: &Home, place: &Path) {
        let (calls_bob, calls_me) = (to(Service::Voicecall, BOB), me(Service::Voicecall));
        let (mut ann_saw, mut bob_saw) = (0, 0);
        let session = ann.does(&calls_bob, dial(BOB)).await;
        println!(
            "\nCALL  Bob's app hears: {}",
            name(&bob.hears(&calls_me, &mut bob_saw).await)
        );
        let answer = Command::Answer {
            session: session.clone(),
            camera: false,
            microphone: true,
        };
        bob.does(&calls_me, answer).await;
        for _ in 0..2 {
            println!(
                "  Ann's app hears: {}",
                name(&ann.hears(&calls_bob, &mut ann_saw).await)
            );
        }
        println!("  They talk for {} seconds.", PIECES / 50);
        let talk = async |home: &Home, right: &Reach| {
            let mut clock = tokio::time::interval(Duration::from_millis(20));
            for position in 0..PIECES {
                clock.tick().await;
                home.sends(right, &session, melody(position)).await;
            }
        };
        let listen = async |home: &Home, right: &Reach| {
            let mut sound = Vec::new();
            let mut same = 0;
            for position in 0..PIECES {
                let frame = home.receives(right, &session).await;
                same += u64::from(frame == melody(position));
                sound.extend(frame.bytes);
            }
            (same, sound)
        };
        let ((), (), (at_bob, sound), (at_ann, _)) = tokio::join!(
            talk(ann, &calls_bob),
            talk(bob, &calls_me),
            listen(bob, &calls_me),
            listen(ann, &calls_bob),
        );
        println!("  Bob heard {at_bob} of {PIECES} pieces as they were sent, and Ann {at_ann}.");
        let file = place.join("what-bob-heard.wav");
        match std::fs::write(&file, wav(&sound)) {
            Ok(()) => println!("  To listen to it, open {}", file.display()),
            Err(error) => println!("  The sound file could not be written: {error}"),
        }
        let hangup = Command::Hangup { session };
        ann.does(&calls_bob, hangup).await;
        println!(
            "  Bob's app hears: {}",
            name(&bob.hears(&calls_me, &mut bob_saw).await)
        );
    }

    async fn stream(ann: &Home, bob: &Home) {
        let (mine, anns) = (me(Service::Streaming), to(Service::Streaming, ANN));
        let channel = "counting".to_string();
        let publish = Command::Publish {
            channel: channel.clone(),
        };
        let stream = ann.does(&mine, publish).await;
        let subscribe = Command::Subscribe {
            publisher: ANN.into(),
            channel,
        };
        let session = bob.does(&anns, subscribe).await;
        let number = |position: u64| Frame {
            track: Track::Data,
            position,
            bytes: position.to_string().into_bytes(),
        };
        let said = |frame: Frame| String::from_utf8_lossy(&frame.bytes).into_owned();
        let mut heard = Vec::new();
        for position in 1..=3 {
            ann.sends(&mine, &stream, number(position)).await;
            heard.push(said(bob.receives(&anns, &session).await));
        }
        println!("\nSTREAM  Bob receives {}", heard.join(" "));
        let pause = Command::Pause {
            session: session.clone(),
        };
        bob.does(&anns, pause).await;
        for position in 4..=6 {
            ann.sends(&mine, &stream, number(position)).await;
        }
        println!("  He pauses. Ann goes on with 4 5 6.");
        let seek = Command::Seek {
            session: session.clone(),
            position: 2,
        };
        bob.does(&anns, seek).await;
        let mut heard = Vec::new();
        for _ in 2..=6 {
            heard.push(said(bob.receives(&anns, &session).await));
        }
        println!("  He goes back to 2 and receives {}", heard.join(" "));
        ann.does(&mine, Command::Stop { session: stream }).await;
        println!(
            "  Ann stops. Bob's app hears: {}",
            name(&bob.hears(&anns, &mut 0).await)
        );
    }

    async fn errors(ann: &Home, bob: &Home) {
        println!("\nERRORS  the same five for every service");
        println!("  unreachable: at the start, when Bob's Home did not run");
        let calls_cat = to(Service::Voicecall, CAT);
        says(
            "Ann calls Cat, who is no contact",
            ann.ask(&calls_cat, dial(CAT)).await,
        );
        let calls_bob = to(Service::Voicecall, BOB);
        let session = ann.does(&calls_bob, dial(BOB)).await;
        let calls_ann = to(Service::Voicecall, ANN);
        says(
            "Bob calls while Ann's call rings",
            bob.ask(&calls_ann, dial(ANN)).await,
        );
        ann.does(&calls_bob, Command::Hangup { session }).await;
        let writes = to(Service::Messaging, BOB);
        says(
            "Ann asks the messages for a call",
            ann.ask(&writes, dial(BOB)).await,
        );
        says(
            "Ann calls Bob with the right to call Cat",
            ann.ask(&calls_cat, dial(BOB)).await,
        );
        ann.board.person_away(ANN);
        says(
            "Ann's own module stops, and she calls",
            ann.ask(&calls_bob, dial(BOB)).await,
        );
    }

    fn name(event: &Event) -> String {
        let ending = |why: &Option<CommandError>| match why {
            None => "ended".to_string(),
            Some(error) => format!("ended ({})", error.code()),
        };
        match event {
            Event::Ringing(ring) if ring.incoming => "ringing, a call comes in".into(),
            Event::Ringing(_) => "ringing at the other side".into(),
            Event::Answered(_) => "answered".into(),
            Event::Busy(_) => "busy".into(),
            Event::NoAnswer(_) => "no-answer".into(),
            Event::Ended(_, why) => ending(why),
            Event::Received(message) => format!("received, {}", message.body),
            Event::Delivered(_) => "delivered".into(),
            Event::Read(_) => "read".into(),
        }
    }
}
