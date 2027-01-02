//! A Home, the stand-in relay service and the clock, for the tests here.

use crate::stand_in::*;
use crate::{Event, HomeCard, Now, Step, Talk};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(crate) const CHAINS: [u64; 4] = [1, 20, 8453, 11_155_111];

pub(crate) fn card() -> HomeCard {
    HomeCard {
        name: "ElastOS Home".into(),
        description: "Approve requests from your ElastOS Home".into(),
        url: "http://localhost:3000".into(),
    }
}

pub(crate) struct World {
    pub(crate) talk: Talk,
    pub(crate) relay: Relay,
    pub(crate) now: Now,
}

impl World {
    pub(crate) fn new() -> Self {
        let mut world = Self {
            talk: Talk::new(CHAINS.to_vec()).unwrap(),
            relay: Relay::default(),
            now: Now {
                unix: START,
                steady: Instant::now(),
            },
        };
        let step = world.talk.line_opened(world.now);
        assert_eq!(world.carry(step), []);
        world
    }
    /// A Home with a phone that allowed everything.
    pub(crate) fn connected() -> (Self, Phone) {
        let mut world = Self::new();
        let mut phone = world.code();
        let events = world.settle(&mut phone, all());
        assert!(matches!(events[..], [Event::Connected(_)]), "{events:?}");
        (world, phone)
    }
    pub(crate) fn code(&mut self) -> Phone {
        let (code, step) = self.talk.connect(&card(), self.now).unwrap();
        assert_eq!(self.carry(step), []);
        Phone::scan(code.as_str(), &self.relay)
    }
    pub(crate) fn settle(&mut self, phone: &mut Phone, namespaces: Value) -> Vec<Event> {
        let yes = phone.yes();
        assert_eq!(self.deliver(&phone.pairing.topic(), &yes), []);
        let settled = phone.settle(namespaces, self.now.unix + 7 * DAY);
        self.deliver(&phone.topic(), &settled)
    }
    /// Takes Home's frames to the relay service and its answers back.
    pub(crate) fn carry(&mut self, step: Step) -> Vec<Event> {
        let mut events = step.events;
        for frame in step.frames {
            assert!(frame.len() <= crate::MAX_FRAME);
            if let Some(answer) = self.relay.take(&frame) {
                let step = self.talk.receive(&answer, self.now);
                events.extend(self.carry(step));
            }
        }
        events
    }
    /// Brings one message to Home. The relay service gets its receipt each time.
    pub(crate) fn deliver(&mut self, topic: &str, message: &str) -> Vec<Event> {
        let (id, frame) = self.relay.delivery(topic, message);
        let step = self.talk.receive(&frame, self.now);
        let events = self.carry(step);
        assert_eq!(self.relay.receipts.last(), Some(&id), "no receipt");
        events
    }
    pub(crate) fn says(&mut self, phone: &Phone, message: &str) -> Vec<Event> {
        self.deliver(&phone.topic(), message)
    }
    pub(crate) fn wait(&mut self, seconds: u64) -> Vec<Event> {
        self.now.unix += seconds;
        self.now.steady += Duration::from_secs(seconds);
        let step = self.talk.tick(self.now);
        self.carry(step)
    }
    /// Home stops and starts again from what it kept.
    pub(crate) fn restart(&mut self) {
        let saved = self.talk.save().unwrap();
        self.talk = Talk::restore(&saved, CHAINS.to_vec(), self.now).unwrap();
    }
    pub(crate) fn open_line(&mut self) -> Vec<Event> {
        self.relay.listening.clear();
        let step = self.talk.line_opened(self.now);
        self.carry(step)
    }
}
