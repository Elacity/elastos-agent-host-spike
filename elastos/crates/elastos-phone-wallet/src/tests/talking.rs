use super::world::*;
use crate::seal::Key;
use crate::stand_in::*;
use crate::{
    Account, Answer, Ask, AskId, End, Event, Ignored, Now, Refusal, Refused, Stage, Talk, What, Why,
};
use serde_json::{json, Map, Value};
use std::time::Duration;

const HASH: &str = "0x7f6e504bfad60b485450578e05678ed3e8e8c4751d3c6160be17160d63ec90f9";

fn words(chain: u64, address: &str) -> Ask {
    Ask {
        chain,
        address: address.into(),
        what: What::Words(b"Hello".to_vec()),
        seconds: 300,
    }
}
fn fields(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}
fn payment(change: impl FnOnce(&mut Map<String, Value>)) -> Ask {
    let mut transaction = fields(json!({"from": ADDRESS, "to": OTHER, "value": "0x10",
        "data": "0x", "chainId": "0x1"}));
    change(&mut transaction);
    Ask {
        what: What::Payment(transaction),
        ..words(1, ADDRESS)
    }
}
fn asked(world: &mut World, ask: &Ask) -> (AskId, Vec<Event>) {
    let (id, step) = world.talk.ask(ask, world.now).unwrap();
    (id, world.carry(step))
}
fn questions(world: &World) -> usize {
    world
        .relay
        .tags()
        .iter()
        .filter(|tag| **tag == 1108)
        .count()
}
fn answered(id: AskId, late: bool, answer: Answer) -> Vec<Event> {
    vec![Event::Answer { id, late, answer }]
}

#[test]
fn from_the_square_code_to_the_last_answer() {
    let mut world = World::new();
    let (code, step) = world.talk.connect(&card(), world.now).unwrap();
    assert_eq!(world.carry(step), []);
    // The published form of the code, and when it ends.
    let mut phone = Phone::scan(code.as_str(), &world.relay);
    let topic = phone.pairing.topic();
    assert_eq!(
        code.as_str(),
        format!(
            "wc:{topic}@2?relay-protocol=irn&symKey={}&expiryTimestamp={}",
            hex::encode(phone.pairing.bytes()),
            START + 300
        )
    );
    let posted = world.relay.posted.last().unwrap();
    assert_eq!((posted.tag, posted.ttl), (1100, 300));
    assert!(posted.prompt, "the phone is woken for a new code");
    assert_eq!(phone.proposal["method"], "wc_sessionPropose");
    let params = &phone.proposal["params"];
    assert_eq!(params["relays"], json!([{"protocol": "irn"}]));
    assert_eq!(params["requiredNamespaces"], json!({}));
    assert_eq!(
        params["optionalNamespaces"],
        json!({"eip155": {
            "chains": ["eip155:1", "eip155:20", "eip155:8453", "eip155:11155111"],
            "methods": ["personal_sign", "eth_sendTransaction"],
            "events": ["accountsChanged", "chainChanged"]}})
    );
    assert_eq!(params["proposer"]["metadata"]["name"], "ElastOS Home");
    assert_eq!(params["expiryTimestamp"], START + 300);

    // What Home did not ask for is left out, and the name cannot turn the line around.
    let account = |chain| Account {
        chain,
        address: ADDRESS.into(),
        can_sign: true,
        can_pay: true,
    };
    let events = world.settle(&mut phone, all());
    let connection = world.talk.connection().unwrap();
    assert_eq!(events, [Event::Connected(connection.clone())]);
    assert_eq!(connection.phone, "Stand-in Wallet");
    assert_eq!(connection.accounts, [account(1), account(8453)]);
    assert_eq!(connection.until, START + 7 * DAY);
    let receipt = world.relay.posted.last().unwrap();
    assert_eq!((receipt.tag, receipt.ttl), (1103, 300));
    assert!(!receipt.prompt, "and not for a receipt");
    assert_eq!(phone.hears(receipt)["result"], true);
    // The code is used up: Home listens to the connection alone.
    assert_eq!(world.relay.listening, [phone.topic()]);

    let (id, events) = asked(&mut world, &words(1, &ADDRESS.to_lowercase()));
    assert_eq!(events, []);
    let question = world.relay.posted.last().unwrap();
    assert_eq!((question.tag, question.ttl), (1108, 300));
    assert!(question.prompt, "the phone is woken for a question");
    let heard = phone.hears(question);
    assert_eq!(heard["id"], id.0);
    assert_eq!(heard["method"], "wc_sessionRequest");
    assert_eq!(
        heard["params"],
        json!({"chainId": "eip155:1", "request": {"method": "personal_sign",
            "params": ["0x48656c6c6f", ADDRESS], "expiryTimestamp": START + 300}})
    );
    let signed = phone.answer(id.0, json!("0xabcd"));
    assert_eq!(
        world.says(&phone, &signed),
        answered(id, false, Answer::Signature("0xabcd".into()))
    );

    let ask = payment(|_| {});
    let (id, _) = asked(&mut world, &ask);
    let heard = phone.hears(world.relay.posted.last().unwrap());
    let What::Payment(transaction) = ask.what else {
        unreachable!()
    };
    assert_eq!(heard["params"]["request"]["method"], "eth_sendTransaction");
    assert_eq!(heard["params"]["request"]["params"], json!([transaction]));
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
    assert_eq!(world.talk.waiting(), []);

    let step = world.talk.end(world.now);
    assert_eq!(world.carry(step), [Event::Ended(End::ByHome)]);
    let goodbye = world.relay.posted.last().unwrap();
    assert_eq!((goodbye.tag, goodbye.ttl), (1112, DAY));
    let heard = phone.hears(goodbye);
    assert_eq!(heard["method"], "wc_sessionDelete");
    assert_eq!(heard["params"]["code"], 6000);
    assert_eq!(world.talk.connection(), None);
    assert!(world.relay.listening.is_empty());
}

#[test]
fn a_changed_byte_changes_nothing_at_any_step() {
    let mut world = World::new();
    let mut phone = world.code();
    let spoil = |message: &str| {
        let at = message.len() / 2;
        let other = if &message[at..=at] == "A" { "B" } else { "A" };
        format!("{}{other}{}", &message[..at], &message[at + 1..])
    };
    let broken = [Event::Ignored(Ignored::BrokenSeal)];
    let pairing = phone.pairing.topic();
    let yes = phone.yes();
    assert_eq!(world.deliver(&pairing, &spoil(&yes)), broken);
    // The right one still counts after each.
    assert_eq!(world.deliver(&pairing, &yes), []);
    let settled = phone.settle(all(), START + 7 * DAY);
    assert_eq!(world.says(&phone, &spoil(&settled)), broken);
    assert_eq!(world.talk.connection(), None);
    assert!(matches!(
        world.says(&phone, &settled)[..],
        [Event::Connected(_)]
    ));
    let (id, _) = asked(&mut world, &payment(|_| {}));
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(world.says(&phone, &spoil(&paid)), broken);
    assert_eq!(world.talk.waiting().len(), 1);
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
    let bye = phone.request("wc_sessionDelete", json!({"code": 6000, "message": "bye"}));
    assert_eq!(world.says(&phone, &spoil(&bye)), broken);
    assert!(world.talk.connection().is_some());
}

#[test]
fn a_new_code_and_a_cancel_make_the_older_code_void() {
    let mut world = World::new();
    let mut first = world.code();
    let mut second = world.code();
    // A phone that has read the older code hears that it is over.
    let told = world
        .relay
        .posted
        .iter()
        .find(|posted| posted.tag == 1000)
        .expect("the older code is taken back");
    assert_eq!(told.topic, first.pairing.topic());
    assert_eq!(
        read(&first.pairing, &told.message)["method"],
        "wc_pairingDelete"
    );
    let not_ours = [Event::Ignored(Ignored::NotOurs)];
    let late = first.yes();
    assert_eq!(world.deliver(&first.pairing.topic(), &late), not_ours);
    assert!(matches!(
        world.settle(&mut second, all())[..],
        [Event::Connected(_)]
    ));

    let mut world = World::new();
    let mut phone = world.code();
    let step = world.talk.end(world.now);
    assert_eq!(world.carry(step), []);
    let late = phone.yes();
    assert_eq!(world.deliver(&phone.pairing.topic(), &late), not_ours);
    assert_eq!(world.talk.connection(), None);
}

#[test]
fn a_connection_that_stands_is_not_replaced_by_a_new_code() {
    let (mut world, _phone) = World::connected();
    assert_eq!(
        world.talk.connect(&card(), world.now).err(),
        Some(Refusal::AlreadyConnected)
    );
    assert!(world.talk.connection().is_some());
}

#[test]
fn a_code_that_leads_nowhere_says_why() {
    let no = |code: i64| {
        let mut world = World::new();
        let phone = world.code();
        let no = write(
            &phone.pairing,
            &json!({"id": phone.proposal["id"], "jsonrpc": "2.0", "error": {"code": code, "message": ""}}),
        );
        let events = world.deliver(&phone.pairing.topic(), &no);
        assert!(world.relay.listening.is_empty());
        events
    };
    assert_eq!(no(5000), [Event::NotConnected(Why::Declined)]);
    // An error is not the person's no.
    assert_eq!(no(-32603), [Event::NotConnected(Why::Unusable)]);

    let allowed = |namespaces: Value| {
        let mut world = World::new();
        let mut phone = world.code();
        let events = world.settle(&mut phone, namespaces);
        assert_eq!(world.talk.connection(), None);
        assert!(world.relay.listening.is_empty());
        let reply = phone.hears(world.relay.posted.last().unwrap());
        assert!(
            reply["error"]["code"].is_i64(),
            "the phone is told: {reply}"
        );
        events
    };
    let eip = |accounts: Value, methods: Value| json!({"eip155": {"accounts": accounts, "methods": methods, "events": []}});
    let good = json!([format!("eip155:1:{ADDRESS}")]);
    for nothing in [
        json!({}),
        json!({"solana": {"accounts": ["solana:5:abc"], "methods": ["personal_sign"], "events": []}}),
        eip(
            json!([format!("eip155:137:{ADDRESS}")]),
            json!(["personal_sign"]),
        ),
        eip(good.clone(), json!(["eth_signTypedData"])),
        eip(json!([]), json!(["personal_sign"])),
    ] {
        assert_eq!(
            allowed(nothing.clone()),
            [Event::NotConnected(Why::NothingAllowed)],
            "{nothing}"
        );
    }
    for unusable in [
        json!([]),
        eip(json!(["eip155:1:0x12"]), json!(["personal_sign"])),
        eip(
            json!([format!("eip155:01:{ADDRESS}")]),
            json!(["personal_sign"]),
        ),
        eip(
            json!([format!("solana:1:{ADDRESS}")]),
            json!(["personal_sign"]),
        ),
        eip(json!([1]), json!(["personal_sign"])),
        eip(good.clone(), json!("personal_sign")),
        json!({"eip155:8453": {"accounts": good, "methods": ["personal_sign"], "events": []}}),
    ] {
        assert_eq!(
            allowed(unusable.clone()),
            [Event::NotConnected(Why::Unusable)],
            "{unusable}"
        );
    }
}

#[test]
fn a_settlement_of_another_key_or_of_yesterday_is_refused() {
    for (own_key, expiry) in [(false, START + DAY), (true, START)] {
        let mut world = World::new();
        let mut phone = world.code();
        let yes = phone.yes();
        assert_eq!(world.deliver(&phone.pairing.topic(), &yes), []);
        let public = if own_key {
            phone.public()
        } else {
            "11".repeat(32)
        };
        let settled = phone.request(
            "wc_sessionSettle",
            json!({"relay": {"protocol": "irn"}, "namespaces": all(), "expiry": expiry,
                "controller": {"publicKey": public, "metadata": {"name": "Wallet"}}}),
        );
        assert_eq!(
            world.says(&phone, &settled),
            [Event::NotConnected(Why::Unusable)]
        );
        assert_eq!(world.talk.connection(), None);
    }
}

#[test]
fn a_clock_that_is_put_back_makes_nothing_live_longer() {
    let over = |world: &mut World, seconds: u64| {
        world.now = Now {
            unix: START - DAY,
            steady: world.now.steady + Duration::from_secs(seconds),
        };
        let step = world.talk.tick(world.now);
        world.carry(step)
    };
    let mut world = World::new();
    let mut phone = world.code();
    assert_eq!(over(&mut world, 299), []);
    assert_eq!(over(&mut world, 1), [Event::NotConnected(Why::TimeOver)]);
    let late = phone.yes();
    assert_eq!(
        world.deliver(&phone.pairing.topic(), &late),
        [Event::Ignored(Ignored::NotOurs)]
    );

    // A phone that said yes and never settled.
    let mut world = World::new();
    let mut phone = world.code();
    let yes = phone.yes();
    assert_eq!(world.deliver(&phone.pairing.topic(), &yes), []);
    assert_eq!(over(&mut world, 300), [Event::NotConnected(Why::TimeOver)]);
    assert_eq!(world.relay.tags().last(), Some(&1112), "the phone is told");

    let (mut world, _phone) = World::connected();
    let (id, _) = asked(&mut world, &words(1, ADDRESS));
    assert_eq!(over(&mut world, 300), [Event::NoAnswer(id)]);
    assert_eq!(over(&mut world, 7 * DAY), [Event::Ended(End::TimeOver)]);
    assert_eq!(world.talk.connection(), None);
}

#[test]
fn what_is_over_does_not_count_before_anybody_looked() {
    // No tick in between: the message itself finds the time over.
    let mut world = World::new();
    let mut phone = world.code();
    world.now.unix += 300;
    let late = phone.yes();
    assert_eq!(
        world.deliver(&phone.pairing.topic(), &late),
        [
            Event::NotConnected(Why::TimeOver),
            Event::Ignored(Ignored::NotOurs)
        ]
    );
    let (mut world, _phone) = World::connected();
    world.now.unix += 7 * DAY;
    assert_eq!(world.talk.connection().map(|_| ()), Some(()));
    assert_eq!(
        world.talk.ask(&words(1, ADDRESS), world.now).err(),
        Some(Refusal::NoConnection)
    );
    let (_, step) = world.talk.connect(&card(), world.now).unwrap();
    assert_eq!(world.carry(step), [Event::Ended(End::TimeOver)]);
}

#[test]
fn a_refused_question_uses_nothing_up() {
    let (mut world, mut phone) = World::connected();
    let more = phone.request(
        "wc_sessionUpdate",
        json!({"namespaces": {
            "eip155:1": {"accounts": [format!("eip155:1:{ADDRESS}")], "methods": ["personal_sign", "eth_sendTransaction"], "events": []},
            "eip155:20": {"accounts": [format!("eip155:20:{ADDRESS}")], "methods": ["personal_sign"], "events": []}}}),
    );
    assert!(matches!(world.says(&phone, &more)[..], [Event::Changed(_)]));
    let time = |seconds| Ask {
        seconds,
        ..words(1, ADDRESS)
    };
    let refused = [
        (words(1, OTHER), Refusal::AddressNotAllowed),
        (words(8453, ADDRESS), Refusal::AddressNotAllowed),
        (words(137, ADDRESS), Refusal::AddressNotAllowed),
        (
            Ask {
                chain: 20,
                ..payment(|fields| drop(fields.insert("chainId".into(), json!("0x14"))))
            },
            Refusal::KindNotAllowed,
        ),
        (
            payment(|fields| drop(fields.insert("from".into(), json!(OTHER)))),
            Refusal::BadInput("the paying address"),
        ),
        (
            payment(|fields| drop(fields.remove("from"))),
            Refusal::BadInput("the paying address"),
        ),
        (
            payment(|fields| drop(fields.insert("chainId".into(), json!("0x14")))),
            Refusal::BadInput("the chain of the payment"),
        ),
        (
            payment(|fields| drop(fields.remove("chainId"))),
            Refusal::BadInput("the chain of the payment"),
        ),
        (
            payment(|fields| drop(fields.insert("value".into(), json!(16)))),
            Refusal::BadInput("a field of the payment"),
        ),
        (
            payment(|fields| drop(fields.insert("tip".into(), json!("0x1")))),
            Refusal::BadInput("a field of the payment"),
        ),
        (
            payment(|fields| drop(fields.insert("to".into(), json!("0x12")))),
            Refusal::BadInput("a field of the payment"),
        ),
        (
            Ask {
                what: What::Words(Vec::new()),
                ..words(1, ADDRESS)
            },
            Refusal::BadInput("the words"),
        ),
        (
            Ask {
                what: What::Words(vec![b'a'; crate::MAX_FRAME]),
                ..words(1, ADDRESS)
            },
            Refusal::TooLarge,
        ),
        (time(299), Refusal::BadInput("the time for the answer")),
        (
            time(7 * DAY + 1),
            Refusal::BadInput("the time for the answer"),
        ),
    ];
    let before = (world.relay.posted.len(), world.talk.save().unwrap());
    for (ask, refusal) in &refused {
        assert_eq!(world.talk.check(ask, world.now), Err(*refusal), "{ask:?}");
        assert_eq!(
            world.talk.ask(ask, world.now).err(),
            Some(*refusal),
            "{ask:?}"
        );
    }
    world.talk.line_closed();
    assert_eq!(
        world.talk.ask(&words(1, ADDRESS), world.now).err(),
        Some(Refusal::LineClosed)
    );
    assert_eq!(world.talk.waiting(), []);
    assert_eq!(
        (world.relay.posted.len(), world.talk.save().unwrap()),
        before
    );
    // The same question goes through when the line is back, and a look before
    // uses nothing up either.
    assert_eq!(world.open_line(), []);
    assert_eq!(world.talk.check(&words(1, ADDRESS), world.now), Ok(()));
    assert_eq!(world.talk.save().unwrap(), before.1);
    asked(&mut world, &words(1, ADDRESS));
    assert_eq!(questions(&world), 1);
}

#[test]
fn a_question_is_sent_once_whatever_breaks() {
    let (mut world, phone) = World::connected();
    world.relay.silent = true;
    let (id, _) = asked(&mut world, &payment(|_| {}));
    let waiting = |world: &World| {
        world
            .talk
            .waiting()
            .iter()
            .map(|waiting| (waiting.id, waiting.relay_has_it, waiting.late))
            .collect::<Vec<_>>()
    };
    assert_eq!(waiting(&world), [(id, false, false)]);
    // The line breaks before the relay service says anything, then Home starts again.
    world.talk.line_closed();
    world.relay.silent = false;
    assert_eq!(world.open_line(), []);
    world.restart();
    assert_eq!(world.open_line(), []);
    assert_eq!(questions(&world), 1);
    assert_eq!(world.relay.listening, [phone.topic()]);
    assert_eq!(waiting(&world), [(id, false, false)]);
    // The answer still finds its question, and once only.
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
    let nobody_asked = [Event::Ignored(Ignored::NotOurs)];
    assert_eq!(world.says(&phone, &paid), nobody_asked);
    let foreign = phone.answer(7, json!(HASH));
    assert_eq!(world.says(&phone, &foreign), nobody_asked);
}

#[test]
fn only_the_persons_no_is_a_no() {
    let (mut world, phone) = World::connected();
    for code in [4001, 5000, 5001, 5002, 5003] {
        let (id, _) = asked(&mut world, &payment(|_| {}));
        let no = phone.error(id.0, code);
        assert_eq!(
            world.says(&phone, &no),
            answered(id, false, Answer::Declined)
        );
    }
    for code in [-32000, 8000, 0] {
        let (id, _) = asked(&mut world, &payment(|_| {}));
        let no = phone.error(id.0, code);
        assert_eq!(
            world.says(&phone, &no),
            answered(id, false, Answer::Failed(code))
        );
    }
    // Unreadable is neither, and leaves the question open for a readable answer.
    let (id, _) = asked(&mut world, &payment(|_| {}));
    let (signing, _) = asked(&mut world, &words(1, ADDRESS));
    for odd in [
        phone.answer(id.0, Value::Null),
        phone.answer(id.0, json!("0x12")),
        phone.answer(id.0, json!({"hash": HASH})),
        phone.say(&json!({"id": id.0, "jsonrpc": "2.0"})),
        phone.say(&json!({"id": id.0, "jsonrpc": "2.0", "error": "no"})),
        phone.say(&json!({"id": id.0, "jsonrpc": "2.0", "result": HASH, "error": {"code": 4001}})),
    ] {
        assert_eq!(
            world.says(&phone, &odd),
            answered(id, false, Answer::Unreadable)
        );
    }
    let odd = phone.answer(signing.0, json!("signed"));
    assert_eq!(
        world.says(&phone, &odd),
        answered(signing, false, Answer::Unreadable)
    );
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
}

#[test]
fn a_payment_that_is_answered_too_late_is_still_told() {
    let (mut world, phone) = World::connected();
    let (id, _) = asked(&mut world, &payment(|_| {}));
    assert_eq!(world.wait(299), []);
    assert_eq!(world.wait(1), [Event::NoAnswer(id)]);
    assert_eq!(world.wait(1), [], "told once");
    world.restart();
    assert_eq!(world.open_line(), []);
    assert!(world.talk.waiting()[0].late);
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, true, Answer::Paid(HASH.into()))
    );
    assert_eq!(world.talk.waiting(), []);
}

#[test]
fn a_relay_service_that_refuses_proves_nothing_about_the_phone() {
    let (mut world, phone) = World::connected();
    world.relay.refuses = true;
    let (id, events) = asked(&mut world, &payment(|_| {}));
    assert_eq!(events, [Event::RelayRefused(Refused::Sending(Some(id)))]);
    assert_eq!(world.talk.waiting().len(), 1);
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
    world.talk.line_closed();
    assert_eq!(world.open_line(), [Event::RelayRefused(Refused::Listening)]);
}

#[test]
fn an_old_message_that_is_repeated_changes_nothing() {
    let (mut world, mut phone) = World::connected();
    let namespaces = |chain: u64| {
        json!({"namespaces": {"eip155": {"accounts": [format!("eip155:{chain}:{ADDRESS}")],
            "methods": ["personal_sign"], "events": []}}})
    };
    let chains = |world: &World| {
        let connection = world.talk.connection().unwrap();
        connection
            .accounts
            .iter()
            .map(|account| account.chain)
            .collect::<Vec<_>>()
    };
    let older = phone.request("wc_sessionUpdate", namespaces(1));
    let newer = phone.request("wc_sessionUpdate", namespaces(20));
    assert!(matches!(
        world.says(&phone, &older)[..],
        [Event::Changed(_)]
    ));
    assert_eq!(world.relay.tags().last(), Some(&1105));
    assert!(matches!(
        world.says(&phone, &newer)[..],
        [Event::Changed(_)]
    ));
    assert_eq!(chains(&world), [20]);
    let sent = world.relay.posted.len();
    for restart in [false, true] {
        if restart {
            world.restart();
            assert_eq!(world.open_line(), []);
        }
        assert_eq!(
            world.says(&phone, &older),
            [Event::Ignored(Ignored::Repeated)]
        );
        assert_eq!(chains(&world), [20]);
    }
    assert_eq!(world.relay.posted.len(), sent, "nothing is answered twice");
    // An address that was taken back is not asked any more.
    assert_eq!(
        world.talk.ask(&words(1, ADDRESS), world.now).err(),
        Some(Refusal::AddressNotAllowed)
    );
    // A list that nobody can read takes nothing away.
    let odd = phone.request("wc_sessionUpdate", json!({"namespaces": [1]}));
    assert_eq!(
        world.says(&phone, &odd),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
    assert_eq!(chains(&world), [20]);
    let reply = phone.hears(world.relay.posted.last().unwrap());
    assert_eq!(reply["error"]["code"], 1003);
}

#[test]
fn a_connection_gets_longer_by_the_phone_and_never_shorter() {
    let (mut world, mut phone) = World::connected();
    let until = |world: &World| world.talk.connection().unwrap().until;
    assert_eq!(world.wait(DAY), []);
    let shorter = phone.request("wc_sessionExtend", json!({"expiry": START + 2 * DAY}));
    assert_eq!(
        world.says(&phone, &shorter),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
    let reply = phone.hears(world.relay.posted.last().unwrap());
    assert_eq!(reply["error"]["code"], 1004);
    assert_eq!(until(&world), START + 7 * DAY);
    // The phones of today send no time; the specification has one. Neither gets more than 7 days.
    let longer = phone.request("wc_sessionExtend", json!({}));
    assert!(matches!(
        world.says(&phone, &longer)[..],
        [Event::Changed(_)]
    ));
    assert_eq!(until(&world), START + 8 * DAY);
    assert_eq!(world.wait(DAY), []);
    let longer = phone.request("wc_sessionExtend", json!({"expiry": START + 900 * DAY}));
    assert!(matches!(
        world.says(&phone, &longer)[..],
        [Event::Changed(_)]
    ));
    assert_eq!(until(&world), START + 9 * DAY);
}

#[test]
fn what_the_person_chooses_on_the_phone_is_told() {
    let (mut world, mut phone) = World::connected();
    let mut event = |name: &str, data: Value| {
        let message = phone.request(
            "wc_sessionEvent",
            json!({"event": {"name": name, "data": data}, "chainId": "eip155:1"}),
        );
        world.says(&phone, &message)
    };
    let here = [Event::AccountChosen(Some(ADDRESS.into()))];
    assert_eq!(
        event("accountsChanged", json!([ADDRESS.to_lowercase()])),
        here
    );
    assert_eq!(
        event("accountsChanged", json!([format!("eip155:1:{ADDRESS}")])),
        here
    );
    for elsewhere in [json!([OTHER]), json!([]), json!([5])] {
        assert_eq!(
            event("accountsChanged", elsewhere),
            [Event::AccountChosen(None)]
        );
    }
    for data in [
        json!(8453),
        json!("0x2105"),
        json!("eip155:8453"),
        json!("8453"),
    ] {
        assert_eq!(
            event("chainChanged", data),
            [Event::ChainChosen(Some(8453))]
        );
    }
    for elsewhere in [json!(137), json!(null)] {
        assert_eq!(event("chainChanged", elsewhere), [Event::ChainChosen(None)]);
    }
    assert_eq!(
        event("message", json!("hello")),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
}

#[test]
fn the_phone_ends_it_and_open_questions_stay_unknown() {
    let (mut world, mut phone) = World::connected();
    let (id, _) = asked(&mut world, &payment(|_| {}));
    let ping = phone.request("wc_sessionPing", json!({}));
    assert_eq!(world.says(&phone, &ping), []);
    assert_eq!(world.relay.tags().last(), Some(&1115));
    let bye = phone.request("wc_sessionDelete", json!({"code": 6000, "message": "bye"}));
    assert_eq!(
        world.says(&phone, &bye),
        [Event::NoAnswer(id), Event::Ended(End::ByPhone)]
    );
    assert_eq!(world.relay.tags().last(), Some(&1113));
    assert_eq!(world.talk.connection(), None);
    assert_eq!(world.talk.waiting(), []);
    let again = phone.request("wc_sessionPing", json!({}));
    assert_eq!(
        world.says(&phone, &again),
        [Event::Ignored(Ignored::NotOurs)]
    );
}

#[test]
fn a_phone_that_takes_the_code_back_ends_the_attempt() {
    let mut world = World::new();
    let mut phone = world.code();
    let mut on_pairing = |world: &mut World, method: &str| {
        let id = phone.number();
        let message = write(
            &phone.pairing,
            &json!({"id": id, "jsonrpc": "2.0", "method": method, "params": {}}),
        );
        world.deliver(&phone.pairing.topic(), &message)
    };
    assert_eq!(on_pairing(&mut world, "wc_pairingPing"), []);
    assert_eq!(world.relay.tags().last(), Some(&1003));
    assert_eq!(
        on_pairing(&mut world, "wc_pairingDelete"),
        [Event::NotConnected(Why::Declined)]
    );
    assert_eq!(world.relay.tags().last(), Some(&1001));
}

#[test]
fn homes_own_words_sent_back_change_nothing() {
    let mut world = World::new();
    let phone = world.code();
    let proposal = world.relay.posted[0].clone();
    assert_eq!(
        world.deliver(&phone.pairing.topic(), &proposal.message),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
    let (mut world, phone) = World::connected();
    let (id, _) = asked(&mut world, &payment(|_| {}));
    let question = world.relay.posted.last().unwrap().clone();
    let sent = world.relay.posted.len();
    assert_eq!(
        world.says(&phone, &question.message),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
    // An answer to it, sent back once more, would close the question.
    assert_eq!(world.relay.posted.len(), sent);
    assert_eq!(world.talk.waiting()[0].id, id);
}

#[test]
fn a_goodbye_waits_for_the_line_and_not_for_ever() {
    for (days, told) in [(0, true), (1, false)] {
        let (mut world, phone) = World::connected();
        world.talk.line_closed();
        let step = world.talk.end(world.now);
        assert!(step.frames.is_empty(), "nothing goes out on a closed line");
        assert_eq!(step.events, [Event::Ended(End::ByHome)]);
        world.restart();
        world.wait(days * DAY);
        assert_eq!(world.open_line(), []);
        let last = world.relay.posted.last().unwrap();
        assert_eq!(last.tag == 1112, told);
        if told {
            assert_eq!(phone.hears(last)["method"], "wc_sessionDelete");
            // Given to the relay service once, it does not go out again.
            let sent = world.relay.posted.len();
            world.talk.line_closed();
            assert_eq!(world.open_line(), []);
            assert_eq!(world.relay.posted.len(), sent);
        }
    }
}

#[test]
fn a_restart_goes_on_with_the_code_on_the_screen() {
    let mut world = World::new();
    let mut phone = world.code();
    world.restart();
    assert_eq!(world.open_line(), []);
    let yes = phone.yes();
    assert_eq!(world.deliver(&phone.pairing.topic(), &yes), []);
    world.restart();
    assert_eq!(world.open_line(), []);
    let settled = phone.settle(all(), START + 7 * DAY);
    assert!(matches!(
        world.says(&phone, &settled)[..],
        [Event::Connected(_)]
    ));
}

#[test]
fn a_kept_state_that_was_changed_is_refused_and_never_read_as_empty() {
    let (mut world, phone) = World::connected();
    asked(&mut world, &payment(|_| {}));
    let saved = world.talk.save().unwrap();
    let restore = |bytes: &[u8]| {
        Talk::restore(bytes, CHAINS.to_vec(), world.now).map(|talk| talk.connection())
    };
    assert_eq!(restore(&saved).unwrap(), world.talk.connection());
    for cut in 0..saved.len() {
        assert_eq!(restore(&saved[..cut]).err(), Some(Refusal::SavedUnreadable));
    }
    let text = String::from_utf8(saved.to_vec()).unwrap();
    for (from, to) in [
        ("/v1\"", "/v2\""),
        ("{", "{\"more\":1,"),
        (&hex::encode(phone.session.as_ref().unwrap().bytes()), "00"),
    ] {
        let changed = text.replacen(from, to, 1);
        assert_ne!(changed, text, "{from}");
        assert_eq!(
            restore(changed.as_bytes()).err(),
            Some(Refusal::SavedUnreadable)
        );
    }
}

#[test]
fn one_connection_takes_only_so_many_questions_and_messages() {
    let (mut world, _phone) = World::connected();
    for _ in 0..16 {
        asked(&mut world, &words(1, ADDRESS));
    }
    assert_eq!(
        world.talk.ask(&words(1, ADDRESS), world.now).err(),
        Some(Refusal::TooManyOpen)
    );
    let (mut world, mut phone) = World::connected();
    let mut ended = Vec::new();
    for _ in 0..5000 {
        let ping = phone.request("wc_sessionPing", json!({}));
        ended = world.says(&phone, &ping);
        if !ended.is_empty() {
            break;
        }
    }
    assert_eq!(ended, [Event::Ended(End::TooManyMessages)]);
    assert_eq!(world.relay.tags().last(), Some(&1112), "the phone is told");
}

#[test]
fn frames_that_nobody_knows_change_nothing() {
    let (mut world, _phone) = World::connected();
    let unknown = [Event::Ignored(Ignored::UnknownFrame)];
    for frame in [
        "",
        "[]",
        "{}",
        "null",
        r#"{"id":1,"jsonrpc":"2.0","result":true}"#,
        r#"{"id":1,"jsonrpc":"2.0","method":"irn_other","params":{}}"#,
        r#"{"id":1,"jsonrpc":"2.0","method":"irn_subscription","params":{"data":{"topic":1}}}"#,
        r#"{"id":[1],"jsonrpc":"2.0","method":"irn_subscription","params":{"data":{"topic":"a","message":"b"}}}"#,
        &"a".repeat(crate::MAX_FRAME + 1),
    ] {
        let step = world.talk.receive(frame, world.now);
        assert_eq!(step.events, unknown);
        assert!(step.frames.is_empty());
    }
}

#[test]
fn the_address_of_the_line_is_signed_and_takes_no_odd_project() {
    let world = World::new();
    let address = world.talk.address("stand-in-project", world.now).unwrap();
    let (token, project) = address
        .strip_prefix("wss://relay.walletconnect.org/?auth=")
        .and_then(|rest| rest.split_once("&projectId="))
        .unwrap();
    assert_eq!(project, "stand-in-project");
    let parts: Vec<_> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    let claims: Value = serde_json::from_slice(
        &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, parts[1])
            .unwrap(),
    )
    .unwrap();
    assert_eq!(claims["aud"], "wss://relay.walletconnect.org");
    assert_eq!(claims["iat"], START);
    assert_eq!(claims["exp"], START + DAY);
    let named = claims["iss"]
        .as_str()
        .unwrap()
        .strip_prefix("did:key:z")
        .unwrap();
    let named = bs58::decode(named).into_vec().unwrap();
    assert_eq!(named[..2], [0xed, 0x01]);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &named[2..])
        .verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, parts[2])
                .unwrap(),
        )
        .unwrap();
    // The same Home has the same name there after a start.
    let again = Talk::restore(&world.talk.save().unwrap(), CHAINS.to_vec(), world.now).unwrap();
    let again = again.address("stand-in-project", world.now).unwrap();
    let name = |address: &str| {
        address
            .split('.')
            .nth(3)
            .map(|claims| claims[..90].to_owned())
    };
    assert_eq!(name(&address), name(&again));
    for odd in ["", "short", "with space", "a&auth=b-long", &"a".repeat(129)] {
        assert_eq!(
            world.talk.address(odd, world.now).err(),
            Some(Refusal::BadInput("the project"))
        );
    }
}

#[test]
fn nothing_that_is_printed_holds_a_key() {
    let mut world = World::new();
    let (code, step) = world.talk.connect(&card(), world.now).unwrap();
    let key = code.as_str().split("symKey=").nth(1).unwrap()[..64].to_owned();
    assert!(!format!("{code:?}").contains(&key));
    assert!(!format!("{:?}", world.talk).contains(&key));
    assert!(!format!("{step:?}").contains(&key));
    let own: Key = Key::from_bytes([7; 32]);
    assert!(!format!("{own:?}").contains("07, 07") && !format!("{own:?}").contains("7, 7"));
}

#[test]
fn no_two_questions_share_a_number_when_the_clock_is_put_back() {
    let (mut world, _phone) = World::connected();
    let mut last = AskId(0);
    for restart in [false, false, true, false] {
        if restart {
            world.restart();
            assert_eq!(world.open_line(), []);
        }
        let (id, _) = asked(&mut world, &words(1, ADDRESS));
        assert!(id > last, "{id:?} after {last:?}");
        last = id;
        world.now.unix -= DAY;
    }
}

#[test]
fn a_late_word_about_an_older_message_takes_no_newer_one_away() {
    let mut world = World::new();
    world.relay.silent = true;
    let (_, older) = world.talk.connect(&card(), world.now).unwrap();
    let published = older
        .frames
        .iter()
        .find(|frame| frame.contains("irn_publish"))
        .unwrap();
    let published: Value = serde_json::from_str(published).unwrap();
    let (_, step) = world.talk.connect(&card(), world.now).unwrap();
    assert_eq!(world.carry(step), []);
    let late = json!({"id": published["id"], "jsonrpc": "2.0", "result": true});
    let step = world.talk.receive(&late.to_string(), world.now);
    assert_eq!(world.carry(step), []);
    // The goodbye to the older code and the newer code both go out again.
    world.relay.posted.clear();
    assert_eq!(world.open_line(), []);
    assert_eq!(world.relay.tags(), [1000, 1100]);
}

#[test]
fn a_relay_service_that_never_answers_fills_nothing() {
    let mut world = World::new();
    world.relay.silent = true;
    for _ in 0..300 {
        world.code();
    }
    assert!(world.talk.line.unsent.len() <= 64);
    assert!(world.talk.line.calls.len() <= 256);
    let last = world.relay.posted.last().unwrap().clone();
    assert_eq!(last.tag, 1100);
    world.restart();
    world.relay.posted.clear();
    assert_eq!(world.open_line(), []);
    assert!(world.relay.posted.len() <= 64);
    // The newest is kept, the oldest are given up.
    assert_eq!(world.relay.posted.last().unwrap().message, last.message);
}

#[test]
fn what_the_relay_service_refuses_goes_out_a_few_times_and_no_more() {
    let (mut world, _phone) = World::connected();
    world.relay.refuses = true;
    let step = world.talk.end(world.now);
    world.carry(step);
    for round in 0..40 {
        if round % 3 == 0 {
            world.restart();
        }
        world.open_line();
    }
    let tags = world.relay.tags();
    let sent = tags.iter().filter(|tag| **tag == 1112).count();
    assert!((2..=10).contains(&sent), "{sent}");
    assert!(world.talk.line.unsent.is_empty());
}

#[test]
fn what_waited_for_a_connection_that_ended_is_void() {
    for by_phone in [true, false] {
        let (mut world, mut phone) = World::connected();
        world.relay.silent = true;
        for _ in 0..3 {
            let longer = phone.request("wc_sessionExtend", json!({}));
            world.says(&phone, &longer);
        }
        let last = if by_phone {
            let bye = phone.request("wc_sessionDelete", json!({}));
            world.says(&phone, &bye);
            1113
        } else {
            let step = world.talk.end(world.now);
            world.carry(step);
            1112
        };
        world.relay.posted.clear();
        assert_eq!(world.open_line(), []);
        assert_eq!(world.relay.tags(), [last], "only the last word");
    }
    // A code whose time is over leaves nothing behind.
    let mut world = World::new();
    world.relay.silent = true;
    world.code();
    assert_eq!(world.wait(300), [Event::NotConnected(Why::TimeOver)]);
    assert!(world.talk.line.unsent.is_empty());
}

#[test]
fn a_signature_that_comes_too_late_is_nothing() {
    let (mut world, phone) = World::connected();
    let (id, _) = asked(&mut world, &words(1, ADDRESS));
    assert_eq!(world.wait(300), [Event::NoAnswer(id)]);
    assert_eq!(world.talk.waiting(), []);
    let late = phone.answer(id.0, json!("0xabcd"));
    assert_eq!(
        world.says(&phone, &late),
        [Event::Ignored(Ignored::NotOurs)]
    );
    // Nobody looked at the time before it came.
    let (id, _) = asked(&mut world, &words(1, ADDRESS));
    world.now.unix += 300;
    let late = phone.answer(id.0, json!("0xabcd"));
    assert_eq!(
        world.says(&phone, &late),
        [Event::NoAnswer(id), Event::Ignored(Ignored::NotOurs)]
    );
}

#[test]
fn payments_without_an_answer_close_the_way_for_a_day_at_most() {
    let (mut world, phone) = World::connected();
    let mut first = None;
    for _ in 0..4 {
        for _ in 0..16 {
            let (id, _) = asked(&mut world, &payment(|_| {}));
            first.get_or_insert(id);
        }
        assert_eq!(world.wait(300).len(), 16);
    }
    assert_eq!(world.talk.waiting().len(), 64);
    assert_eq!(
        world.talk.ask(&words(1, ADDRESS), world.now).err(),
        Some(Refusal::TooManyOpen)
    );
    world.restart();
    assert_eq!(world.open_line(), []);
    assert_eq!(world.wait(DAY), [], "that nobody knows was told before");
    assert_eq!(world.talk.waiting(), []);
    let gone = phone.answer(first.unwrap().0, json!(HASH));
    assert_eq!(
        world.says(&phone, &gone),
        [Event::Ignored(Ignored::NotOurs)]
    );
    asked(&mut world, &words(1, ADDRESS));
}

#[test]
fn a_clock_that_is_far_off_breaks_nothing() {
    for unix in [20_000_000_000, u64::MAX] {
        let mut world = World::new();
        world.code();
        world.now.unix = unix;
        // The number of each frame is checked by the stand-in relay service.
        let step = world.talk.tick(world.now);
        assert_eq!(step.frames.len(), 1, "Home stops listening");
        assert_eq!(world.carry(step), [Event::NotConnected(Why::TimeOver)]);
        assert_eq!(world.open_line(), []);
        assert_eq!(
            world.talk.connect(&card(), world.now).err(),
            Some(Refusal::BadInput("the clock"))
        );
        // Put right again, everything goes on, also on the same line.
        world.now.unix = START;
        world.code();
        world.code();
        assert_eq!(world.open_line(), []);
    }
}

#[test]
fn a_goodbye_and_the_new_code_have_their_own_numbers() {
    let mut world = World::new();
    let first = world.code();
    world.now.unix -= DAY;
    let second = world.code();
    let goodbye = world
        .relay
        .posted
        .iter()
        .find(|posted| posted.tag == 1000)
        .unwrap();
    let numbers = [
        first.proposal["id"].as_u64().unwrap(),
        read(&first.pairing, &goodbye.message)["id"]
            .as_u64()
            .unwrap(),
        second.proposal["id"].as_u64().unwrap(),
    ];
    assert!(numbers[0] < numbers[1] && numbers[0] < numbers[2]);
    assert_ne!(numbers[1], numbers[2]);
    let (id, _) = {
        let mut second = second;
        world.settle(&mut second, all());
        asked(&mut world, &words(1, ADDRESS))
    };
    assert!(id.0 > numbers[1].max(numbers[2]));
}

#[test]
fn a_kept_state_beyond_its_limits_is_refused() {
    type Change = Box<dyn Fn(&mut Value)>;
    fn many(list: &mut Value, count: usize) {
        let one = list[0].clone();
        *list = Value::Array(vec![one; count]);
    }
    let (mut world, mut phone) = World::connected();
    asked(&mut world, &payment(|_| {}));
    // One word of the phone while the relay service is silent: its answer waits.
    world.relay.silent = true;
    let ping = phone.request("wc_sessionPing", json!({}));
    assert_eq!(world.says(&phone, &ping), []);
    let saved = world.talk.save().unwrap();
    let restore = |bytes: &[u8]| {
        Talk::restore(bytes, CHAINS.to_vec(), world.now)
            .map(|_| ())
            .err()
    };
    assert_eq!(restore(&saved), None);
    let kept: Value = serde_json::from_slice(&saved).unwrap();
    let with = |change: &Change| {
        let mut changed = kept.clone();
        change(&mut changed);
        assert_ne!(changed, kept);
        restore(changed.to_string().as_bytes())
    };
    let changes: Vec<Change> = vec![
        Box::new(|kept| kept["last_id"] = json!(1_u64 << 53)),
        Box::new(|kept| many(&mut kept["unsent"], 65)),
        Box::new(|kept| kept["unsent"][0]["message"] = json!("a".repeat(crate::MAX_FRAME + 1))),
        Box::new(|kept| {
            let questions = &mut kept["link"]["stands"]["questions"];
            many(questions, 17);
            for place in 0..16 {
                questions[place]["id"] = json!(place);
            }
        }),
        // Two with one number.
        Box::new(|kept| many(&mut kept["link"]["stands"]["questions"], 2)),
        Box::new(|kept| kept["link"]["stands"]["questions"][0]["id"] = json!(u64::MAX)),
        Box::new(|kept| many(&mut kept["link"]["stands"]["accounts"], 257)),
        Box::new(|kept| kept["link"]["stands"]["accounts"][0]["address"] = json!("0x12")),
        Box::new(|kept| kept["link"]["stands"]["phone"] = json!("a".repeat(81))),
        Box::new(|kept| {
            kept["link"]["stands"]["channel"]["heard"] = json!(["a".repeat(200)]);
        }),
    ];
    for (place, change) in changes.iter().enumerate() {
        assert_eq!(with(change), Some(Refusal::SavedUnreadable), "{place}");
    }
    let mut padded = saved.to_vec();
    padded.resize(2 * 1024 * 1024, b' ');
    assert_eq!(restore(&padded), Some(Refusal::SavedUnreadable));
    // A number at its end is no reason to fall over.
    let mut last = kept.clone();
    last["unsent"][0]["number"] = json!(u64::MAX);
    let mut talk = Talk::restore(last.to_string().as_bytes(), CHAINS.to_vec(), world.now).unwrap();
    drop(talk.end(world.now));
}

#[test]
fn a_phone_cannot_make_the_kept_state_grow_without_end() {
    let mut world = World::new();
    let mut phone = world.code();
    let accounts = |count: usize| {
        let accounts: Vec<_> = (0..count)
            .map(|number| format!("eip155:1:0x{number:040x}"))
            .collect();
        json!({"eip155": {"accounts": accounts, "methods": ["personal_sign"], "events": []}})
    };
    assert_eq!(
        world.settle(&mut phone, accounts(257)),
        [Event::NotConnected(Why::Unusable)]
    );
    let mut phone = world.code();
    assert!(matches!(
        world.settle(&mut phone, accounts(256))[..],
        [Event::Connected(_)]
    ));
    let many = phone.request("wc_sessionUpdate", json!({"namespaces": accounts(257)}));
    assert_eq!(
        world.says(&phone, &many),
        [Event::Ignored(Ignored::UnknownMessage)]
    );
    assert_eq!(world.talk.connection().unwrap().accounts.len(), 256);
    // A number of the phone that would need more room than it shows.
    for odd in ["\u{1}", "a\"b", "a\\b", "\u{202e}"] {
        let odd = phone.say(&json!({"id": odd, "jsonrpc": "2.0", "method": "wc_sessionPing"}));
        assert_eq!(
            world.says(&phone, &odd),
            [Event::Ignored(Ignored::UnknownMessage)]
        );
    }
    world.relay.silent = true;
    for number in 1..4090 {
        let ping = phone.say(
            &json!({"id": format!("{number:064}"), "jsonrpc": "2.0", "method": "wc_sessionPing"}),
        );
        assert_eq!(world.says(&phone, &ping), []);
    }
    assert!(world.talk.save().unwrap().len() < 512 * 1024);
    world.restart();
}

#[test]
fn an_answer_whose_number_comes_back_as_text_still_counts() {
    let (mut world, phone) = World::connected();
    let (id, _) = asked(&mut world, &payment(|_| {}));
    for odd in ["", "x", " 1", "+1", "01"] {
        let odd = phone.say(&json!({"id": odd, "jsonrpc": "2.0", "result": HASH}));
        assert_eq!(
            world.says(&phone, &odd),
            [Event::Ignored(Ignored::UnknownMessage)]
        );
    }
    let paid = phone.say(&json!({"id": id.0.to_string(), "jsonrpc": "2.0", "result": HASH}));
    assert_eq!(
        world.says(&phone, &paid),
        answered(id, false, Answer::Paid(HASH.into()))
    );
}

#[test]
fn a_line_that_is_refused_late_is_still_heard_of() {
    let (mut world, mut phone) = World::connected();
    world.relay.silent = true;
    let step = world.talk.line_opened(world.now);
    let listens = step
        .frames
        .iter()
        .find(|frame| frame.contains("irn_subscribe"))
        .unwrap();
    let listens: Value = serde_json::from_str(listens).unwrap();
    for _ in 0..200 {
        let ping = phone.request("wc_sessionPing", json!({}));
        assert_eq!(world.says(&phone, &ping), []);
    }
    let refused = json!({"id": listens["id"], "jsonrpc": "2.0", "error": {"code": -32000}});
    let step = world.talk.receive(&refused.to_string(), world.now);
    assert_eq!(step.events, [Event::RelayRefused(Refused::Listening)]);
}

#[test]
fn kept_messages_that_share_a_number_are_told_apart() {
    let (mut world, mut phone) = World::connected();
    world.relay.silent = true;
    for _ in 0..2 {
        let longer = phone.request("wc_sessionExtend", json!({}));
        world.says(&phone, &longer);
    }
    let mut kept: Value = serde_json::from_slice(&world.talk.save().unwrap()).unwrap();
    for place in 0..2 {
        kept["unsent"][place]["number"] = json!(7);
    }
    let kept = kept.to_string();
    world.talk = Talk::restore(kept.as_bytes(), CHAINS.to_vec(), world.now).unwrap();
    let step = world.talk.line_opened(world.now);
    let published = step
        .frames
        .iter()
        .find(|frame| frame.contains("irn_publish"))
        .unwrap();
    let published: Value = serde_json::from_str(published).unwrap();
    let has_it = json!({"id": published["id"], "jsonrpc": "2.0", "result": true});
    drop(world.talk.receive(&has_it.to_string(), world.now));
    assert_eq!(world.talk.line.unsent.len(), 1);
}

#[test]
fn a_question_that_was_taken_back_hears_no_answer() {
    let (mut world, phone) = World::connected();
    let (kept, _) = asked(&mut world, &payment(|_| {}));
    let (id, _) = asked(&mut world, &payment(|_| {}));
    world.talk.withdraw(id);
    let left: Vec<_> = (world.talk.waiting().iter()).map(|one| one.id).collect();
    assert_eq!(left, [kept]);
    let paid = phone.answer(id.0, json!(HASH));
    assert_eq!(
        world.says(&phone, &paid),
        [Event::Ignored(Ignored::NotOurs)]
    );
    assert_eq!(world.wait(300), [Event::NoAnswer(kept)]);
}

#[test]
fn the_talk_says_where_it_is() {
    let mut world = World::new();
    assert_eq!(world.talk.stage(), Stage::None);
    assert!(world.talk.line_is_open() && !world.talk.has_unsent());
    let mut phone = world.code();
    let until = START + 300;
    assert_eq!(world.talk.stage(), Stage::CodeShown { until });
    let yes = phone.yes();
    assert_eq!(world.deliver(&phone.pairing.topic(), &yes), []);
    assert_eq!(world.talk.stage(), Stage::Settling { until });
    let settled = phone.settle(all(), START + DAY);
    world.says(&phone, &settled);
    let until = START + DAY;
    assert_eq!(world.talk.stage(), Stage::Connected { until });
    world.talk.line_closed();
    drop(world.talk.end(world.now));
    assert_eq!(world.talk.stage(), Stage::None);
    assert!(!world.talk.line_is_open() && world.talk.has_unsent());
}
