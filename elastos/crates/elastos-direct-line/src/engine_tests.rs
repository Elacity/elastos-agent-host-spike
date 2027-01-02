//! Homes on a pretend network: the houses, the routers and the clock are the
//! test's own.
use super::*;
use serde_json::{json, Value};

/// One computer. Behind a router its packets carry the router's address, and
/// only somebody it has written to can write back.
struct Computer {
    engine: Engine,
    here: SocketAddr,
    router: Option<Router>,
    /// What Home has on disk, and whether the disk takes more.
    disk: String,
    full: bool,
    got: Vec<(Key, Vec<u8>)>,
    looked_up: Vec<String>,
}

struct Router {
    outside: SocketAddr,
    open_to: Vec<SocketAddr>,
}

struct World {
    now: Millis,
    computers: Vec<Computer>,
    /// Every packet that was on a line, for somebody who copies them.
    copied: Vec<(SocketAddr, SocketAddr, Vec<u8>)>,
    cut: bool,
}

fn at(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

impl World {
    fn new() -> Self {
        Self {
            now: 5,
            computers: Vec::new(),
            copied: Vec::new(),
            cut: false,
        }
    }

    /// A computer whose key is made of `key`, in the house of its address.
    fn add(&mut self, key: u8, here: &str, outside: Option<&str>) -> usize {
        let here = at(here);
        let mut engine = Engine::new([key; 32], Notes::new(here.port()), self.now);
        engine.set_local(self.now, local(here));
        self.computers.push(Computer {
            engine,
            here,
            router: outside.map(|outside| Router {
                outside: at(outside),
                open_to: Vec::new(),
            }),
            disk: Notes::new(here.port()).write(),
            full: false,
            got: Vec::new(),
            looked_up: Vec::new(),
        });
        self.computers.len() - 1
    }

    fn ask(&mut self, who: usize, question: Value) -> Value {
        let computer = &mut self.computers[who];
        let (disk, full) = (&mut computer.disk, computer.full);
        let mut keep = |text: &str| {
            if !full {
                *disk = text.to_owned();
            }
            !full
        };
        let (answer, effects) = computer
            .engine
            .ask(self.now, &question.to_string(), &mut keep);
        self.carry(who, effects);
        serde_json::from_str(&answer).unwrap()
    }

    fn make(&mut self, who: usize, name: &str) -> String {
        let made = self.ask(who, json!({"make": {"name": name, "outside": ""}}));
        made["text"].as_str().expect("an address").to_owned()
    }

    fn join(&mut self, who: usize, text: &str) -> Value {
        self.ask(who, json!({"add": {"name": "the other", "text": text}}))
    }

    fn states(&mut self, who: usize) -> Vec<String> {
        let shown = self.ask(who, json!({"list": {}}));
        let lines = shown["lines"].as_array().unwrap().iter();
        lines
            .map(|line| line["state"].as_str().unwrap().to_owned())
            .collect()
    }

    fn send(&mut self, who: usize, to: u8, text: &[u8]) {
        let effects = self.computers[who].engine.send(self.now, &[to; 32], text);
        self.carry(who, effects);
    }

    /// Bring packets where they go, and what comes back of them.
    fn carry(&mut self, from: usize, effects: Vec<Effect>) {
        let mut waiting = VecDeque::from([(from, effects)]);
        while let Some((from, effects)) = waiting.pop_front() {
            for effect in effects {
                match effect {
                    Effect::Deliver(key, packet) => {
                        self.computers[from].got.push((key, packet));
                    }
                    Effect::LookUp(name) => self.computers[from].looked_up.push(name),
                    Effect::Send(Way { to, .. }, packet) => {
                        for (who, source) in self.route(from, to) {
                            self.copied.push((source, to, packet.clone()));
                            let effects = self.hand(who, source, &packet);
                            waiting.push_back((who, effects));
                        }
                    }
                }
            }
        }
    }

    fn route(&mut self, from: usize, to: SocketAddr) -> Vec<(usize, SocketAddr)> {
        if self.cut {
            return Vec::new();
        }
        let sender = &mut self.computers[from];
        let (house, inside) = (house(sender.here), sender.here);
        let everybody = to.ip() == IpAddr::V4(everybody(sender.here));
        let source = match &mut sender.router {
            Some(router) if house != self::house(to) => {
                router.open_to.push(to);
                router.outside
            }
            _ => inside,
        };
        let mut found = Vec::new();
        for (who, computer) in self.computers.iter().enumerate() {
            let same_house = self::house(computer.here) == house;
            let reached = if everybody {
                same_house && computer.here.port() == to.port() && who != from
            } else if computer.here == to {
                same_house || computer.router.is_none()
            } else {
                let router = computer.router.as_ref();
                router.is_some_and(|r| r.outside == to && r.open_to.contains(&source))
            };
            if reached {
                found.push((who, source));
            }
        }
        found
    }

    fn hand(&mut self, who: usize, from: impl Into<Way>, packet: &[u8]) -> Vec<Effect> {
        let computer = &mut self.computers[who];
        let (disk, full) = (&mut computer.disk, computer.full);
        let mut keep = |text: &str| {
            if !full {
                *disk = text.to_owned();
            }
            !full
        };
        computer.engine.receive(self.now, from, packet, &mut keep)
    }

    fn wait(&mut self, millis: Millis) {
        let until = self.now + millis;
        while self.now < until {
            self.now += 500;
            for who in 0..self.computers.len() {
                let effects = self.computers[who].engine.tick(self.now);
                self.carry(who, effects);
            }
        }
    }

    /// Stop this Home and start it from what is on its disk.
    fn restart(&mut self, who: usize, here: &str) {
        let computer = &mut self.computers[who];
        computer.here = at(here);
        let notes = Notes::read(&computer.disk).unwrap();
        computer.engine = Engine::new(computer.engine.own, notes, self.now);
        computer.engine.set_local(self.now, local(computer.here));
    }

    fn talk(&mut self, one: usize, other: usize) -> bool {
        let (a, b) = (
            self.computers[one].engine.own[0],
            self.computers[other].engine.own[0],
        );
        for computer in &mut self.computers {
            computer.got.clear();
        }
        self.send(one, b, b"there");
        self.send(other, a, b"and back");
        self.computers[other].got == [([a; 32], b"there".to_vec())]
            && self.computers[one].got == [([b; 32], b"and back".to_vec())]
    }
}

fn house(address: SocketAddr) -> [u8; 3] {
    match address.ip() {
        IpAddr::V4(ip) => ip.octets()[..3].try_into().unwrap(),
        IpAddr::V6(_) => unreachable!("these houses have the older addresses"),
    }
}

fn everybody(here: SocketAddr) -> Ipv4Addr {
    let [a, b, c] = house(here);
    Ipv4Addr::new(a, b, c, 255)
}

fn local(here: SocketAddr) -> Local {
    Local {
        addresses: vec![here.ip()],
        everybody: vec![everybody(here)],
    }
}

const A: &str = "192.168.42.10:23000";
const B: &str = "192.168.42.11:24000";

fn neighbours() -> (World, usize, usize) {
    let mut world = World::new();
    let (a, b) = (world.add(1, A, None), world.add(2, B, None));
    (world, a, b)
}

#[test]
fn one_text_joins_two_homes_and_packets_go_both_ways() {
    let (mut world, a, b) = neighbours();
    assert!(!world.talk(a, b), "strangers");
    let text = world.make(a, "Ben");
    assert_eq!(world.states(a), ["waiting"]);
    assert!(world.join(b, &text)["error"].is_null());
    assert_eq!(
        (world.states(a), world.states(b)),
        (vec!["connected".into()], vec!["connected".into()])
    );
    assert!(world.talk(a, b));
    world.wait(3_600_000);
    assert!(world.talk(a, b), "after a quiet hour");
}

/// Falsifier: bind a second Home in `answered`, or skip the `Taken` answer.
#[test]
fn an_address_belongs_to_the_first_home_that_uses_it() {
    let (mut world, a, b) = neighbours();
    let c = world.add(3, "192.168.42.12:25000", None);
    let text = world.make(a, "Ben");
    world.join(b, &text);
    world.join(c, &text);
    assert_eq!(world.states(c), ["taken"]);
    assert_eq!((world.states(a), world.states(b)).0, ["connected"]);
    assert!(world.talk(a, b));
    world.send(c, 1, b"it is me, Ben");
    assert!(!world.computers[a]
        .got
        .iter()
        .any(|(_, packet)| packet.starts_with(b"it is")));
    // Not even after everybody was started again.
    world.restart(a, A);
    world.wait(2_000);
    assert_eq!(world.states(c), ["taken"]);
    assert!(world.talk(a, b));
}

/// Falsifier: take the path from a hello, without a question of our own.
#[test]
fn a_copied_packet_moves_no_line() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    world.wait(20_000);
    let copies = world.copied.clone();
    let thief = at("10.9.9.9:666");
    for (_, to, packet) in copies {
        for who in [a, b] {
            if world.computers[who].here == to {
                let effects = world.hand(who, thief, &packet);
                world.carry(who, effects);
            }
        }
    }
    assert!(world.talk(a, b), "the line went to the thief");
    world.wait(30_000);
    assert!(world.talk(a, b));
    assert_eq!(world.states(a), ["connected"]);
}

#[test]
fn a_home_behind_a_router_reaches_one_that_can_be_reached() {
    let mut world = World::new();
    let a = world.add(1, "203.0.113.5:23000", None);
    let b = world.add(2, "10.0.0.7:24000", Some("198.51.100.9:61000"));
    let text = world.make(a, "Ben");
    world.join(b, &text);
    assert!(world.talk(a, b));
    world.wait(600_000);
    assert!(world.talk(a, b), "the router's door stays open");
    // The router forgets, and gives the next packets another door.
    let router = world.computers[b].router.as_mut().unwrap();
    router.outside = at("198.51.100.9:62222");
    router.open_to.clear();
    world.wait(15_000);
    assert!(world.talk(a, b), "the new door");
}

/// Falsifier: leave `everybody` out of `round`.
#[test]
fn a_computer_with_a_new_number_is_found_in_the_house() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    // Both change while neither can hear the other.
    world.cut = true;
    world.wait(60_000);
    assert_eq!(world.states(a), ["away"]);
    assert_eq!(world.states(b), ["away"]);
    world.restart(a, "192.168.42.70:23000");
    world.restart(b, "192.168.42.71:24000");
    world.cut = false;
    world.wait(2_000);
    assert!(world.talk(a, b));
}

#[test]
fn making_an_address_identifies_its_line_among_other_waiting_lines() {
    let (mut world, a, _) = neighbours();
    world.make(a, "Ann");
    let made = world.ask(a, json!({"make": {"name": "Ben", "outside": ""}}));
    assert_eq!(made["line_id"], made["lines"][1]["id"]);
    let shown = world.ask(a, json!({"show": {"id": made["line_id"]}}));
    assert_eq!(shown["text"], made["text"]);
}

#[test]
fn a_silent_home_leaves_time_for_the_screen_to_refresh_within_twenty_seconds() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    assert_eq!(world.states(a), ["connected"]);
    world.cut = true;
    world.wait(20_000 - 4_000);
    assert_eq!(world.states(a), ["away"]);
}

#[test]
fn a_line_is_called_connected_only_while_the_other_home_answers() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.cut = true;
    world.join(b, &text);
    assert_eq!(world.states(b), ["searching"]);
    world.cut = false;
    world.wait(2_000);
    assert_eq!(world.states(b), ["connected"]);
    world.cut = true;
    world.wait(GREET + LOST + 1_000);
    assert_eq!(world.states(b), ["away"]);
    // A long silence does not end the search.
    world.wait(3_600_000);
    world.cut = false;
    world.wait(21_000);
    assert_eq!(world.states(b), ["connected"]);
    assert!(world.talk(a, b));
}

/// Falsifier: let `change` keep the new notes when Home could not store them.
#[test]
fn nothing_counts_that_home_could_not_store() {
    let (mut world, a, b) = neighbours();
    world.computers[a].full = true;
    let refused = world.ask(a, json!({"make": {"name": "Ben", "outside": ""}}));
    assert_eq!(refused, json!({"error": "not_saved"}));
    assert!(world.states(a).is_empty());
    world.computers[a].full = false;
    let text = world.make(a, "Ben");
    // The first Home to use the address is not on disk, so it is not in use.
    world.computers[a].full = true;
    world.join(b, &text);
    assert_eq!(world.states(a), ["waiting"]);
    world.send(b, 1, b"early");
    assert!(world.computers[a].got.is_empty());
    world.computers[a].full = false;
    world.wait(20_000);
    assert_eq!(world.states(a), ["connected"]);
    assert!(world.talk(a, b));
}

#[test]
fn a_removed_line_ends_at_once_and_the_other_owner_learns_it() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    let id = world.ask(a, json!({"list": {}}))["lines"][0]["id"].clone();
    let gone = world.ask(a, json!({"remove": {"id": id}}));
    assert_eq!(gone["lines"], json!([]));
    assert!(!world.talk(a, b));
    assert!(world.computers[a].got.is_empty() && world.computers[b].got.is_empty());
    world.wait(GREET + 1_000);
    assert_eq!(world.states(b), ["ended"]);
    assert_eq!(
        world.ask(a, json!({"remove": {"id": id}})),
        json!({"error": "gone"})
    );
    // The same text does not open it again.
    let again = world.ask(b, json!({"list": {}}))["lines"][0]["id"].clone();
    world.ask(b, json!({"remove": {"id": again}}));
    world.join(b, &text);
    world.wait(2_000);
    assert_eq!(world.states(b), ["ended"]);
    // A new one does.
    let text = world.make(a, "Ben");
    world.join(b, &text);
    assert!(world.talk(a, b));
}

#[test]
fn a_name_is_looked_up_and_a_failed_look_forgets_nothing() {
    let mut world = World::new();
    let a = world.add(1, "203.0.113.5:23000", None);
    let b = world.add(2, "10.0.0.7:24000", Some("198.51.100.9:61000"));
    let made = world.ask(
        a,
        json!({"make": {"name": "Ben", "outside": "home.example.org"}}),
    );
    assert_eq!(made["outside"], "home.example.org");
    // The number of the first day is of no use later.
    world.cut = true;
    world.join(b, made["text"].as_str().unwrap());
    assert_eq!(world.computers[b].looked_up, ["home.example.org"]);
    world.restart(a, "203.0.113.77:23000");
    world.cut = false;
    world.wait(5_000);
    assert_eq!(world.states(b), ["searching"]);
    let now = world.now;
    let ben = &mut world.computers[b].engine;
    ben.looked_up(
        now,
        "home.example.org",
        vec!["203.0.113.77".parse().unwrap()],
    );
    ben.looked_up(now, "home.example.org", Vec::new());
    world.wait(1_000);
    assert_eq!(world.states(b), ["connected"]);
    assert_eq!(world.computers[b].looked_up.len(), 1, "once a minute");
}

#[test]
fn what_an_owner_types_is_checked() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    let error = |world: &mut World, question| {
        let said = world.ask(a, question);
        said["error"].as_str().map(str::to_owned)
    };
    let make = |name: &str, outside: &str| json!({"make": {"name": name, "outside": outside}});
    for (question, why) in [
        (make(" ", ""), "name"),
        (make(&"x".repeat(65), ""), "name"),
        (make("a\nb", ""), "name"),
        (make("Ben", "http://home"), "outside"),
        (make("Ben", "home:0"), "outside"),
        (json!({"add": {"name": "Me", "text": text}}), "own"),
        (json!({"add": {"name": "Me", "text": &text[..80]}}), "text"),
        (json!({"show": {"id": "00"}}), "gone"),
        (json!({"make": {"name": "Ben"}}), "question"),
        (json!({"list": {"more": 1}}), "question"),
    ] {
        assert_eq!(
            error(&mut world, question.clone()).as_deref(),
            Some(why),
            "{question}"
        );
    }
    assert_eq!(world.states(a), ["waiting"], "a refusal changes nothing");
    world.join(b, &text);
    assert_eq!(world.join(b, &text), json!({"error": "known"}));
    // An address in use is not shown again: it would open nothing.
    let id = world.ask(a, json!({"list": {}}))["lines"][0]["id"].clone();
    assert_eq!(
        world.ask(a, json!({"show": {"id": id}})),
        json!({"error": "gone"})
    );
}

#[test]
fn an_address_nobody_used_can_be_read_again_and_there_is_an_end() {
    let (mut world, a, _) = neighbours();
    let text = world.make(a, "Ben");
    let id = world.ask(a, json!({"list": {}}))["lines"][0]["id"].clone();
    let show = json!({"show": {"id": id}});
    assert_eq!(world.ask(a, show.clone())["text"], json!(text));
    world.restart(a, "192.168.42.99:23000");
    let later = world.ask(a, show)["text"].as_str().unwrap().to_owned();
    assert_eq!(
        Address::read(&later).unwrap().places,
        ["192.168.42.99:23000"]
    );
    for _ in 1..MAX_LINES {
        world.make(a, "more");
    }
    assert_eq!(
        world.ask(a, json!({"make": {"name": "one more", "outside": ""}})),
        json!({"error": "full"})
    );
    // Removing makes room, and what was removed does not grow for ever.
    for _ in 0..MAX_REMOVED + 8 {
        let id = world.ask(a, json!({"list": {}}))["lines"][0]["id"].clone();
        world.ask(a, json!({"remove": {"id": id}}));
        world.make(a, "again");
    }
    let notes = Notes::read(&world.computers[a].disk).unwrap();
    assert_eq!(notes.lines.len(), MAX_LINES + MAX_REMOVED);
    assert!(world.computers[a].disk.len() < 64 * 1024);
}

#[test]
fn notes_of_another_form_are_not_read_as_empty_ones() {
    let notes = Notes::new(23000);
    assert!(Notes::read(&notes.write()).is_some());
    for wrong in [
        "",
        "{}",
        "null",
        &notes.write().replace("\"form\":1", "\"form\":2"),
        &notes.write().replace("23000", "0"),
    ] {
        assert!(Notes::read(wrong).is_none(), "{wrong}");
    }
}

/// What this Home sends to `to` for a packet that came from there.
fn sent(effects: Vec<Effect>, to: SocketAddr) -> Vec<Vec<u8>> {
    let packets = effects.into_iter().filter_map(|effect| match effect {
        Effect::Send(there, packet) if there.to == to => Some(packet),
        _ => None,
    });
    packets.collect()
}

/// Two Homes use one address in the same moment. Alice has asked both before
/// one of them answers. Falsifier: let `answered` take every answer as the
/// first one, whoever gives it.
#[test]
fn of_two_homes_in_one_moment_only_one_gets_the_address() {
    let (mut world, a, b) = neighbours();
    let c = world.add(3, "192.168.42.12:25000", None);
    let text = world.make(a, "Ben");
    world.cut = true;
    world.join(b, &text);
    world.join(c, &text);
    let mut answers = Vec::new();
    for who in [b, c] {
        let there = world.computers[who].here;
        world.now += 1_000;
        let hellos = world.computers[who].engine.tick(world.now);
        for hello in sent(hellos, at(A)) {
            for question in sent(world.hand(a, there, &hello), there) {
                let answer = sent(world.hand(who, at(A), &question), at(A));
                answers.extend(answer.into_iter().map(|answer| (there, answer)));
            }
        }
    }
    assert!(answers.iter().any(|(there, _)| *there == at(B)));
    assert!(answers.iter().any(|(there, _)| *there != at(B)));
    for (there, answer) in answers {
        world.hand(a, there, &answer);
    }
    world.cut = false;
    world.wait(12_000);
    assert_eq!(world.states(c), ["taken"]);
    assert!(world.talk(a, b));
}

/// Somebody on the way catches Bob's answer and hands it on from a place of
/// their own. Falsifier: do not compare the place in `take_question`.
#[test]
fn an_answer_counts_only_from_the_place_that_was_asked() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    world.cut = true;
    world.wait(GREET + LOST);
    world.now += 20_000;
    let questions = sent(world.computers[a].engine.tick(world.now), at(B));
    assert!(!questions.is_empty());
    for question in questions {
        for answer in sent(world.hand(b, at(A), &question), at(A)) {
            world.hand(a, at("192.168.42.66:666"), &answer);
        }
    }
    assert_eq!(world.states(a), ["away"]);
}

/// Undo brings an older version back, and then the newer one comes again.
/// Falsifier: drop `more` from the notes or from a line.
#[test]
fn what_a_later_version_wrote_survives_this_one() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    let disk = &mut world.computers[a].disk;
    *disk = disk.replacen("{", "{\"colour\":\"green\",", 1);
    *disk = disk.replacen("{\"name\"", "{\"since\":7,\"name\"", 1);
    world.restart(a, A);
    world.join(b, &text);
    assert_eq!(world.states(a), ["connected"]);
    let kept: Value = serde_json::from_str(&world.computers[a].disk).unwrap();
    assert_eq!(
        (&kept["colour"], &kept["lines"][0]["since"]),
        (&json!("green"), &json!(7))
    );
}

/// A computer with a cable and a radio. A router in front of it knows one of
/// its two numbers. Falsifier: let `now_by` give no address.
#[test]
fn packets_leave_from_the_number_that_the_other_home_spoke_to() {
    let (mut world, a, b) = neighbours();
    let cable: IpAddr = "192.168.42.30".parse().unwrap();
    let both = Local {
        addresses: vec![at(A).ip(), cable],
        everybody: vec![everybody(at(A))],
    };
    world.computers[a].engine.set_local(world.now, both);
    let text = world.make(a, "Ben");
    world.cut = true;
    world.join(b, &text);
    world.now += 1_000;
    let hello = world.computers[b].engine.tick(world.now);
    let hello = sent(hello, at(A)).pop().expect("Ben asks");
    let bys = |effects: &[Effect]| -> Vec<Option<IpAddr>> {
        let sent = effects.iter().filter_map(|effect| match effect {
            Effect::Send(way, _) => Some(way.by),
            _ => None,
        });
        sent.collect()
    };
    let there = |by: &str| Way {
        to: at(B),
        by: Some(by.parse().unwrap()),
    };
    // To everybody in the house is to no number of its own.
    let answers = world.hand(a, there("192.168.42.255"), &hello);
    assert!(!answers.is_empty() && bys(&answers).iter().all(Option::is_none));
    world.now += 1_000;
    let answers = world.hand(a, there("192.168.42.30"), &hello);
    assert_eq!(bys(&answers), [Some(cable); 2], "an answer and a question");
    let question = sent(answers, at(B)).pop().unwrap();
    let answer = sent(world.hand(b, at(A), &question), at(A)).remove(0);
    world.hand(a, there("192.168.42.30"), &answer);
    let engine = &mut world.computers[a].engine;
    assert_eq!(bys(&engine.send(world.now, &[2; 32], b"x")), [Some(cable)]);
    let questions = engine.tick(world.now + GREET);
    assert_eq!(bys(&questions), [Some(cable)]);
    // The cable is pulled. Its number is not used any more.
    engine.set_local(world.now, local(at(A)));
    assert_eq!(bys(&engine.send(world.now, &[2; 32], b"x")), [None]);
}

/// A name that no line uses any more is forgotten. Falsifier: leave `names`
/// as it is in `follow_notes`.
#[test]
fn a_name_is_forgotten_when_its_line_is_removed() {
    let mut world = World::new();
    let a = world.add(1, "203.0.113.5:23000", None);
    let b = world.add(2, "10.0.0.7:24000", Some("198.51.100.9:61000"));
    let made = world.ask(
        a,
        json!({"make": {"name": "Ben", "outside": "home.example.org"}}),
    );
    world.cut = true;
    world.join(b, made["text"].as_str().unwrap());
    assert!(world.computers[b]
        .engine
        .names
        .contains_key("home.example.org"));
    let id = world.ask(b, json!({"list": {}}))["lines"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    world.ask(b, json!({"remove": {"id": id}}));
    assert!(!world.computers[b]
        .engine
        .names
        .contains_key("home.example.org"));
}

/// Where these packets go, each place once, and the names that are looked up.
fn goes_to(effects: &[Effect]) -> (Vec<String>, Vec<String>) {
    let (mut places, mut names) = (Vec::new(), Vec::new());
    for effect in effects {
        match effect {
            Effect::Send(way, _) => places.push(way.to.to_string()),
            Effect::LookUp(name) => names.push(name.clone()),
            Effect::Deliver(..) => {}
        }
    }
    places.sort_unstable();
    places.dedup();
    (places, names)
}

/// Ben's Home answers Alice's question, and names these places for itself.
fn names_places(world: &mut World, (a, b): (usize, usize), text: &str, places: &[&str]) {
    let there = world.computers[b].here;
    let line = LineKeys::new(&Address::read(text).unwrap().secret);
    world.now += GREET + 60_000;
    let questions = sent(world.computers[a].engine.tick(world.now), there);
    let question = questions.first().expect("Alice asks");
    let (_, body) = line.open(Side::Maker, question).unwrap();
    let answer = Greeting {
        key: world.computers[b].engine.own,
        nonce: Greeting::read(&body).unwrap().nonce,
        places: places.iter().map(|place| (*place).to_owned()).collect(),
    };
    let answer = line.seal(Side::Guest, Kind::Answer, &answer.write());
    world.hand(a, there, &answer);
}

/// What Alice's Home does when Ben's is silent: everything it knows is tried.
fn looks_for_ben(world: &mut World, a: usize) -> (Vec<String>, Vec<String>) {
    let engine = &mut world.computers[a].engine;
    let mut effects = Vec::new();
    for _ in 0..4 {
        world.now += GREET;
        effects.extend(engine.tick(world.now));
    }
    goes_to(&effects)
}

/// The other owner's Home can name any place for itself. Falsifiers: let
/// `may_greet` be `may_ask` again; look up every name.
#[test]
fn a_home_greets_only_places_that_another_home_may_have() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    let refused = [
        "127.0.0.1:23456",       // this computer
        "192.168.42.10:23456",   // the same, by its number in the house
        "192.168.42.255:23456",  // everybody in the house
        "192.168.42.1:53",       // the router, which is no Home
        "192.168.42.20:1900",    // something else in the house
        "169.254.169.254:23456", // a number of one cable alone
        "10.1.2.3:23456",        // a house that is not this one
        "[::ffff:127.0.0.1]:23456",
    ];
    names_places(&mut world, (a, b), &text, &refused);
    let found = ["192.168.42.11:24000", "192.168.42.255:24000"];
    assert_eq!(
        looks_for_ben(&mut world, a),
        (found.map(str::to_owned).into(), vec![])
    );

    // What a Home may say: another number in this house, and one elsewhere at the
    // port of its router. And one name.
    let fine = [
        "home.example.org:4711",
        "192.168.42.20:24000",
        "203.0.113.9:53",
        "b.example.org:1",
    ];
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    names_places(&mut world, (a, b), &text, &fine);
    let (places, names) = looks_for_ben(&mut world, a);
    let mut found = vec![
        "192.168.42.20:24000",
        "203.0.113.9:53",
        "192.168.42.11:24000",
        "192.168.42.255:24000",
    ];
    found.sort_unstable();
    assert_eq!(places, found);
    assert!(!names.is_empty() && names.iter().all(|name| name == "home.example.org"));

    // A name leads nowhere else than a number does.
    let numbers = [
        "127.0.0.1",
        "192.168.42.1",
        "192.168.42.255",
        "203.0.113.77",
    ];
    let numbers = numbers.map(|ip| ip.parse().unwrap()).into();
    let now = world.now;
    world.computers[a]
        .engine
        .looked_up(now, "home.example.org", numbers);
    found.push("203.0.113.77:4711");
    found.sort_unstable();
    assert_eq!(looks_for_ben(&mut world, a).0, found);
}

/// The text that an owner puts in comes from another owner too. It may name this
/// computer, for two Homes can share one, and never a port that no Home has there.
#[test]
fn a_text_names_no_port_of_something_else_in_the_house() {
    let (mut world, a, b) = neighbours();
    world.cut = true;
    let mut address = Address::read(&world.make(a, "Ben")).unwrap();
    let places = [
        "127.0.0.1:23456",
        "127.0.0.1:53",
        "192.168.42.11:24000", // this very Home
        "192.168.42.1:1900",
        "192.168.42.255:23456",
        "10.1.2.3:23456", // over a private line, perhaps
        "203.0.113.9:53",
    ];
    address.places = places.map(str::to_owned).into();
    world.join(b, &address.write());
    world.now += AGAIN;
    let asked = goes_to(&world.computers[b].engine.tick(world.now)).0;
    assert_eq!(
        asked,
        ["10.1.2.3:23456", "127.0.0.1:23456", "203.0.113.9:53"]
    );
}

/// Ben takes his computer out of the house and comes back, and then both have new
/// numbers. Falsifier: forget `house_port` when it answers from elsewhere.
#[test]
fn a_home_that_was_away_is_found_in_the_house_again() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    assert!(world.talk(a, b));
    world.computers[b].router = Some(Router {
        outside: at("198.51.100.9:61000"),
        open_to: Vec::new(),
    });
    world.restart(b, "10.0.0.7:24000");
    world.wait(2 * SAVE);
    assert!(world.talk(a, b), "from outside");
    let kept: Value = serde_json::from_str(&world.computers[a].disk).unwrap();
    let line = &kept["lines"][0];
    assert_eq!(
        (&line["heard"], &line["house_port"]),
        (&json!("198.51.100.9:61000"), &json!(24000))
    );
    world.cut = true;
    world.wait(60_000);
    world.computers[b].router = None;
    world.restart(a, "192.168.42.70:23000");
    world.restart(b, "192.168.42.71:24000");
    world.cut = false;
    world.wait(2_000);
    assert!(world.talk(a, b), "in the house again");
}

/// Notes of the version before do not say where the other Home answered.
#[test]
fn a_line_of_an_earlier_version_goes_on() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    for (who, here) in [(a, A), (b, B)] {
        let mut notes: Value = serde_json::from_str(&world.computers[who].disk).unwrap();
        let line = notes["lines"][0].as_object_mut().unwrap();
        assert!(line.remove("heard").is_some() && line.remove("house_port").is_some());
        world.computers[who].disk = notes.to_string();
        world.restart(who, here);
    }
    world.wait(2_000);
    assert!(world.talk(a, b));
}

/// Each rule of `may_greet` for a number, for a computer that has both kinds.
#[test]
fn what_speaks_for_a_place_decides_whether_it_is_greeted() {
    let (mut world, a, _) = neighbours();
    let engine = &mut world.computers[a].engine;
    let own = ["192.168.42.10", "2001:db8:1:2::10", "fd00:1::10"];
    engine.set_local(
        world.now,
        Local {
            addresses: own.map(|ip| ip.parse().unwrap()).into(),
            everybody: vec![everybody(at(A))],
        },
    );
    for (place, in_the_text, by_itself) in [
        // In the house, by the first half of the newer number.
        ("[2001:db8:1:2::20]:24000", true, true),
        ("[2001:db8:1:2::20]:53", false, false),
        // Elsewhere.
        ("[2001:db8:9::1]:53", true, true),
        ("203.0.113.9:53", true, true),
        // On a private line, of a kind that this computer has, or has not.
        ("[fd00:9::1]:24000", true, true),
        ("[fd00:9::1]:53", false, false),
        ("192.168.7.9:24000", true, true),
        ("172.16.0.9:24000", true, false),
        ("172.16.0.9:53", false, false),
        ("100.64.0.9:24000", true, false),
        ("100.64.0.9:53", false, false),
        // This computer, and this very Home.
        ("[::1]:24000", true, false),
        ("[2001:db8:1:2::10]:24000", true, false),
        ("[::1]:23000", false, false),
        // No one computer.
        ("[fe80::1]:24000", false, false),
        ("[ff02::1]:24000", false, false),
        ("[::ffff:203.0.113.9]:24000", false, false),
        ("[::192.168.42.1]:24000", false, false),
        // An older number behind a router between both kinds.
        ("[64:ff9b::cb00:7109]:53", true, true),
        ("[64:ff9b::c0a8:2a01]:24000", false, false),
        ("[64:ff9b:1::c0a8:2a01]:24000", false, false),
        ("[64:ff9b::7f00:1]:24000", false, false),
        ("[64:ff9b::ffff:ffff]:24000", false, false),
        ("[2002:c0a8:2a01::1]:24000", false, false),
        ("[2002:cb00:7109::1]:53", true, true),
        ("169.254.1.1:24000", false, false),
        ("0.1.2.3:24000", false, false),
        ("240.0.0.1:24000", false, false),
        ("255.255.255.255:24000", false, false),
        ("192.168.42.255:24000", false, false),
    ] {
        let to = at(place);
        let greets = (engine.may_greet(&to, true), engine.may_greet(&to, false));
        assert_eq!(greets, (in_the_text, by_itself), "{place}");
    }
}

/// A packet of Ben's Home for Alice's.
fn from_ben(text: &str, kind: Kind, nonce: Nonce) -> Vec<u8> {
    let line = LineKeys::new(&Address::read(text).unwrap().secret);
    let greeting = Greeting {
        key: [2; 32],
        nonce,
        places: Vec::new(),
    };
    line.seal(Side::Guest, kind, &greeting.write())
}

/// Ben's Home greets Alice's from there, and answers what it is asked.
fn ben_is_at(world: &mut World, a: usize, text: &str, there: &str) {
    let there = at(there);
    let asks = world.hand(a, there, &from_ben(text, Kind::Hello, [3; 16]));
    let line = LineKeys::new(&Address::read(text).unwrap().secret);
    for packet in sent(asks, there) {
        let (kind, body) = line.open(Side::Maker, &packet).unwrap();
        if kind == Kind::Hello {
            let nonce = Greeting::read(&body).unwrap().nonce;
            world.hand(a, there, &from_ben(text, Kind::Answer, nonce));
        }
    }
    assert_eq!(world.states(a), ["connected"]);
}

/// Behind a second router in the house a Home has a door with any port. Where it
/// answered counts, and that port is not asked of the whole house. Falsifier: leave
/// `heard` out of `round`.
#[test]
fn a_home_is_asked_again_where_it_answered_whatever_the_port() {
    let (mut world, a, _) = neighbours();
    let text = world.make(a, "Ben");
    ben_is_at(&mut world, a, &text, "192.168.42.5:53000");
    // At first the line itself is asked. Then it is lost, and only what is known counts.
    looks_for_ben(&mut world, a);
    assert_eq!(world.states(a), ["away"]);
    let (places, _) = looks_for_ben(&mut world, a);
    assert_eq!(places, ["192.168.42.5:53000"]);
}

/// In another house the number at which Ben's Home answered can be the one of
/// everybody, or this computer's own. Falsifier: ask at `heard` by `may_ask`.
#[test]
fn where_a_home_answered_is_not_asked_when_it_means_another_thing_now() {
    let (mut world, a, _) = neighbours();
    let text = world.make(a, "Ben");
    ben_is_at(&mut world, a, &text, "192.168.42.63:23000");
    let now_at = |own: &str, all: [u8; 4]| Local {
        addresses: vec![own.parse().unwrap()],
        everybody: vec![all.into()],
    };
    for (local, asked) in [
        (now_at("192.168.42.10", [192, 168, 42, 63]), false),
        (now_at("192.168.42.63", [192, 168, 42, 255]), false),
        (now_at("192.168.42.10", [192, 168, 42, 255]), true),
    ] {
        let now = world.now;
        world.computers[a].engine.set_local(now, local);
        // The way that is lost by now does not count.
        looks_for_ben(&mut world, a);
        let (places, _) = looks_for_ben(&mut world, a);
        let there = places.contains(&"192.168.42.63:23000".into());
        assert_eq!(there, asked, "{places:?}");
    }
}

/// Two computers with both kinds of number speak over the newer one. Then both get
/// others. Falsifier: keep the port only of an older number.
#[test]
fn homes_that_spoke_over_the_newer_numbers_are_found_in_the_house_too() {
    let (mut world, a, _) = neighbours();
    let text = world.make(a, "Ben");
    let both = |older: &str, newer: &str| Local {
        addresses: vec![older.parse().unwrap(), newer.parse().unwrap()],
        everybody: vec![everybody(at(A))],
    };
    let now = world.now;
    let engine = &mut world.computers[a].engine;
    engine.set_local(now, both("192.168.42.10", "2001:db8:1:2::10"));
    ben_is_at(&mut world, a, &text, "[2001:db8:1:2::11]:24000");
    let engine = &mut world.computers[a].engine;
    engine.set_local(now, both("192.168.42.70", "2001:db8:7:7::70"));
    let (places, _) = looks_for_ben(&mut world, a);
    assert!(
        places.contains(&"192.168.42.255:24000".into()),
        "{places:?}"
    );
}

/// Everybody in the house hears that question, and one of them can answer from a
/// false place. It is neither used nor kept. Falsifier: take it from any port.
#[test]
fn whoever_answers_for_everybody_answers_from_the_port_that_was_asked() {
    let (mut world, a, _) = neighbours();
    let text = world.make(a, "Ben");
    ben_is_at(&mut world, a, &text, "192.168.42.11:24000");
    looks_for_ben(&mut world, a);
    let line = LineKeys::new(&Address::read(&text).unwrap().secret);
    for (from, state) in [
        ("192.168.42.1:53", "away"),
        ("192.168.42.255:24000", "away"),
        ("192.168.42.71:24000", "connected"),
    ] {
        world.now += GREET;
        let effects = world.computers[a].engine.tick(world.now);
        let asked = sent(effects, at("192.168.42.255:24000"));
        let (_, body) = line.open(Side::Maker, &asked[0]).unwrap();
        let nonce = Greeting::read(&body).unwrap().nonce;
        world.hand(a, at(from), &from_ben(&text, Kind::Answer, nonce));
        assert_eq!(world.states(a), [state], "{from}");
        let kept = world.computers[a].disk.contains(from);
        assert_eq!(kept, state == "connected", "{from}");
    }
}

/// Who sent a packet can be a lie. Falsifiers: let `newer` count for ever, or
/// without `may_greet`; answer a greeting of everybody.
#[test]
fn a_greeting_from_a_false_place_is_not_asked_there_again_and_again() {
    let (mut world, a, b) = neighbours();
    let text = world.make(a, "Ben");
    world.join(b, &text);
    world.cut = true;
    let hello = from_ben(&text, Kind::Hello, [3; 16]);
    assert!(world.hand(a, at("192.168.42.255:1900"), &hello).is_empty());
    assert!(world.hand(a, at("169.254.1.1:24000"), &hello).is_empty());

    let asked_after = |world: &mut World, from: &str, wait: Millis| {
        world.hand(a, at(from), &hello);
        world.now += wait;
        let effects = world.computers[a].engine.tick(world.now);
        goes_to(&effects).0.contains(&from.to_owned())
    };
    // The way to Ben is lost by then, so every place that counts is asked.
    assert!(!asked_after(&mut world, "192.168.42.1:53", LOST + 500));
    assert!(asked_after(&mut world, "203.0.113.50:53", LOST + 500));
    world.now += NEWER;
    let (places, _) = looks_for_ben(&mut world, a);
    assert!(!places.contains(&"203.0.113.50:53".into()), "{places:?}");
}
