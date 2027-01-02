//! A stand-in phone and a stand-in relay service, written from the
//! specification. They live in tests only; nothing leaves this computer.

use crate::seal::{agree, open, public_of, random, seal, Key};
use serde_json::{json, Value};

pub const ADDRESS: &str = "0x1d85568eEAbad713fBB5293B45ea066e552A90De";
pub const OTHER: &str = "0x1456225dE90927193F7A171E64a600416f96f2C8";
pub const START: u64 = 1_798_000_000;
pub const DAY: u64 = 86_400;

pub struct Phone {
    private: Key,
    pub(crate) pairing: Key,
    pub(crate) session: Option<Key>,
    pub proposal: Value,
    next: u64,
}

impl Phone {
    /// Reads the square code and finds the proposal under its topic.
    pub fn scan(code: &str, relay: &Relay) -> Self {
        let (topic, rest) = code
            .strip_prefix("wc:")
            .and_then(|code| code.split_once("@2?"))
            .expect("a code of version 2");
        let part = |name: &str| {
            rest.split('&')
                .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
                .unwrap_or_else(|| panic!("the code has no {name}"))
        };
        assert_eq!(part("relay-protocol"), "irn");
        let key: [u8; 32] = hex::decode(part("symKey")).unwrap().try_into().unwrap();
        let pairing = Key::from_bytes(key);
        assert_eq!(pairing.topic(), topic);
        let posted = relay
            .posted
            .iter()
            .rev()
            .find(|posted| posted.topic == topic && posted.tag == 1100)
            .expect("the proposal waits under the topic of the code");
        let proposal = read(&pairing, &posted.message);
        Self {
            private: Key::from_bytes(random().unwrap()),
            pairing,
            session: None,
            proposal,
            next: START * 1_000_000,
        }
    }
    pub fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    pub fn public(&self) -> String {
        hex::encode(public_of(&self.private))
    }
    pub fn topic(&self) -> String {
        self.session.as_ref().unwrap().topic()
    }
    /// The place of the code, which both ends leave after the yes.
    pub fn pairing_topic(&self) -> String {
        self.pairing.topic()
    }
    /// Says yes on the pairing. The settlement is a message of its own.
    pub fn yes(&mut self) -> String {
        let home: [u8; 32] = hex::decode(
            self.proposal["params"]["proposer"]["publicKey"]
                .as_str()
                .unwrap(),
        )
        .unwrap()
        .try_into()
        .unwrap();
        self.session = agree(&self.private, &home);
        write(
            &self.pairing,
            &json!({"id": self.proposal["id"], "jsonrpc": "2.0", "result": {
                "relay": {"protocol": "irn"}, "responderPublicKey": self.public()}}),
        )
    }
    pub fn settle(&mut self, namespaces: Value, expiry: u64) -> String {
        let public = self.public();
        self.request(
            "wc_sessionSettle",
            json!({"relay": {"protocol": "irn"}, "namespaces": namespaces, "expiry": expiry,
                "controller": {"publicKey": public, "metadata": {"name": "Stand-in \u{202e}Wallet\n",
                    "description": "", "url": "", "icons": []}}}),
        )
    }
    pub fn request(&mut self, method: &str, params: Value) -> String {
        let id = self.number();
        self.say(&json!({"id": id, "jsonrpc": "2.0", "method": method, "params": params}))
    }
    pub fn answer(&self, id: u64, result: Value) -> String {
        self.say(&json!({"id": id, "jsonrpc": "2.0", "result": result}))
    }
    pub fn error(&self, id: u64, code: i64) -> String {
        self.say(&json!({"id": id, "jsonrpc": "2.0", "error": {"code": code, "message": "no"}}))
    }
    pub fn say(&self, words: &Value) -> String {
        write(self.session.as_ref().unwrap(), words)
    }
    pub fn hears(&self, posted: &Posted) -> Value {
        read(self.session.as_ref().unwrap(), &posted.message)
    }
}

pub(crate) fn write(key: &Key, words: &Value) -> String {
    seal(key, random().unwrap(), words.to_string().as_bytes()).unwrap()
}
pub(crate) fn read(key: &Key, envelope: &str) -> Value {
    serde_json::from_slice(&open(key, envelope).expect("sealed for this key")).unwrap()
}

/// What a phone allows when it allows all that Home asks for, and more.
pub fn all() -> Value {
    json!({"eip155": {
        "chains": ["eip155:1", "eip155:137", "eip155:8453"],
        "accounts": [format!("eip155:1:{ADDRESS}"), format!("eip155:137:{ADDRESS}"), format!("eip155:8453:{ADDRESS}")],
        "methods": ["personal_sign", "eth_sendTransaction", "eth_signTypedData"],
        "events": ["accountsChanged", "chainChanged"]}})
}

#[derive(Clone, Debug)]
pub struct Posted {
    pub topic: String,
    pub message: String,
    pub tag: u64,
    pub ttl: u64,
    /// The relay service wakes the phone for it.
    pub prompt: bool,
}

/// Carries messages, says yes to everything, and remembers all it was given.
#[derive(Default)]
pub struct Relay {
    pub posted: Vec<Posted>,
    pub listening: Vec<String>,
    pub receipts: Vec<Value>,
    pub silent: bool,
    pub refuses: bool,
    count: u64,
}

impl Relay {
    /// Takes one frame of Home and gives the relay service's own answer.
    pub fn take(&mut self, frame: &str) -> Option<String> {
        let frame: Value = serde_json::from_str(frame).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        // A larger number is read wrongly by programs that count in fractions.
        assert!(
            frame.get("method").is_none() || frame["id"].as_u64().unwrap() < 1 << 53,
            "{}",
            frame["id"]
        );
        let text = |name: &str| frame["params"][name].as_str().unwrap().to_owned();
        let result = match frame["method"].as_str() {
            None => {
                assert_eq!(frame["result"], true);
                self.receipts.push(frame["id"].clone());
                return None;
            }
            Some("irn_publish") => {
                self.posted.push(Posted {
                    topic: text("topic"),
                    message: text("message"),
                    tag: frame["params"]["tag"].as_u64().unwrap(),
                    ttl: frame["params"]["ttl"].as_u64().unwrap(),
                    prompt: frame["params"]["prompt"] == true,
                });
                json!(true)
            }
            Some("irn_subscribe") => {
                self.listening.push(text("topic"));
                json!(format!("listening-{}", text("topic")))
            }
            Some("irn_unsubscribe") => {
                let topic = text("topic");
                assert_eq!(text("id"), format!("listening-{topic}"));
                self.listening.retain(|kept| *kept != topic);
                json!(true)
            }
            other => panic!("the relay service knows no {other:?}"),
        };
        if self.silent {
            return None;
        }
        Some(if self.refuses {
            json!({"id": frame["id"], "jsonrpc": "2.0", "error": {"code": -32000, "message": "no"}})
                .to_string()
        } else {
            json!({"id": frame["id"], "jsonrpc": "2.0", "result": result}).to_string()
        })
    }
    pub fn delivery(&mut self, topic: &str, message: &str) -> (Value, String) {
        self.count += 1;
        let id = json!(START * 1_000_000_000 + self.count);
        let frame = json!({"id": id, "jsonrpc": "2.0", "method": "irn_subscription", "params": {
            "id": format!("listening-{topic}"),
            "data": {"topic": topic, "message": message, "publishedAt": START * 1000, "tag": 0, "attestation": null}}});
        (id, frame.to_string())
    }
    pub fn tags(&self) -> Vec<u64> {
        self.posted.iter().map(|posted| posted.tag).collect()
    }
}
