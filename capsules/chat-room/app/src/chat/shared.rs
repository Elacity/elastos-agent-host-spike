//! What a message leads to: files that somebody shared, and people's IDs.

use super::*;

/// A file that somebody shared in a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub link: String,
    pub name: Option<String>,
    pub message: Option<(String, String)>,
    /// What Home found: `local`, `available`, `sender_offline`, and so on, or
    /// `checking`, `getting`, `check_failed`, `get_failed`.
    pub state: String,
    pub look: Option<String>,
    pub size: Option<u64>,
    pub sender: String,
    pub cid: String,
}

/// Something in a message that Chat or another app of Home opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leads {
    /// A file with this address, and its name when the message says one.
    File(String, Option<String>),
    /// The ID of a person.
    Person(String),
}

/// Everything that a message leads to, each once, in its order.
pub fn leads(message: &Message) -> Vec<Leads> {
    let text = message.text.as_deref().unwrap_or_default();
    let preview = message.link.as_ref().map(|link| link.url.as_str());
    let links = split_text_links(text).into_iter();
    let links = links.filter_map(|part| match part {
        TextSegment::Link(link) => Some(link),
        TextSegment::Text(_) => None,
    });
    let mut found = Vec::new();
    for link in links.chain(preview) {
        let one = if crate::text::is_shared_file_uri(link) {
            Leads::File(link.into(), crate::text::shared_file_post_name(text, link))
        } else if is_bare_profile_did(link) {
            Leads::Person(link.into())
        } else {
            continue;
        };
        if !found.contains(&one) {
            found.push(one);
        }
    }
    found
}

impl Chat {
    /// Goes where the message leads, the one at this place.
    pub(super) fn follow(&mut self, window: u32, press: Option<u64>, of: &Message, at: usize) {
        match leads(of).into_iter().nth(at) {
            Some(Leads::File(link, name)) => self.look_at_shared(window, of, link, name),
            Some(Leads::Person(id)) => {
                self.close_front(window);
                self.open_app(window, press, "people", json!({ "did": id }));
            }
            None => {}
        }
    }

    fn look_at_shared(&mut self, window: u32, of: &Message, link: String, name: Option<String>) {
        // A person's own message is no source of a file.
        let source = match of.own {
            true => None,
            false => of.conversation.clone().or_else(|| {
                let talk = self.windows.get(&window)?.talk.clone();
                talk.filter(|talk| talk != SHARED)
            }),
        };
        let shared = Shared {
            link,
            name,
            message: source.zip(of.message.clone()),
            state: "checking".into(),
            look: None,
            size: None,
            sender: of.who.clone().filter(|_| !of.own).unwrap_or_default(),
            cid: String::new(),
        };
        self.check_shared(window, shared);
    }

    fn check_shared(&mut self, window: u32, mut shared: Shared) {
        shared.state = "checking".into();
        let (conversation, message) = shared.message.clone().unzip();
        let params = json!({
            "conversation": conversation, "message": message, "link": shared.link,
        });
        let link = shared.link.clone();
        if let Some(it) = self.window(window) {
            it.front = Some(Front::Shared(shared));
            self.ask(What::SharedLook { window, link }, "shared_look", params);
        }
    }

    pub(super) fn go_on_with_shared(
        &mut self,
        window: u32,
        press: Option<u64>,
        mut shared: Shared,
    ) {
        match shared.state.as_str() {
            "local" => self.open_shared(window, press, &shared, None),
            // Its Home may answer all the same, or somebody else has the file.
            "available" | "sender_offline" if shared.look.is_some() => {
                shared.state = "getting".into();
                let link = shared.link.clone();
                let look = json!({ "look": shared.look });
                if let Some(it) = self.window(window) {
                    it.front = Some(Front::Shared(shared));
                }
                let what = What::SharedGet {
                    window,
                    link,
                    press,
                };
                self.ask(what, "shared_get", look);
            }
            "checking" | "getting" => {}
            // They may be there now, or the way was gone for a moment.
            _ => self.check_shared(window, shared),
        }
    }

    fn open_shared(
        &mut self,
        window: u32,
        press: Option<u64>,
        shared: &Shared,
        otherwise: Option<&'static str>,
    ) {
        let Some(press) = press else {
            return;
        };
        let mut start = json!({ "cid": shared.cid });
        if let Some(size) = shared.size {
            start["size"] = json!(size.to_string());
        }
        if let Some(name) = &shared.name {
            start["name"] = json!(name);
        }
        self.acts.push(Act::OpenApp {
            window,
            press,
            app: "library",
            start,
            otherwise,
        });
        if otherwise.is_none() {
            self.close_front(window);
        }
    }

    pub(super) fn shared_came(
        &mut self,
        window: u32,
        link: &str,
        got: Option<Option<u64>>,
        answer: Result<Value, No>,
    ) {
        let front = self.window(window).and_then(|it| it.front.as_mut());
        let Some(Front::Shared(shared)) = front.filter(|front| front.is_shared(link)) else {
            return;
        };
        let waits = if got.is_some() { "getting" } else { "checking" };
        if shared.state != waits {
            return;
        }
        let found = match answer {
            Ok(found) => found,
            Err(_) => {
                let failed = if got.is_some() {
                    "get_failed"
                } else {
                    "check_failed"
                };
                shared.state = failed.into();
                return;
            }
        };
        shared.state = found["state"].as_str().unwrap_or("check_failed").into();
        if let Some(press) = got {
            // The press that asked for the file opens it too, when it came
            // soon. After that the person presses once more.
            if shared.state == "local" {
                let shared = shared.clone();
                self.open_shared(window, press, &shared, Some(""));
            }
            return;
        }
        shared.look = found["look"].as_str().map(str::to_string);
        shared.size = found["size"].as_u64();
        shared.cid = found["cid"].as_str().unwrap_or_default().into();
        if let Some(sender) = found["sender"].as_str().filter(|name| !name.is_empty()) {
            shared.sender = sender.into();
        }
    }
}
