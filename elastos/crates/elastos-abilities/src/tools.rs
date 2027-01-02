//! The door for an AI's helper: one JSON line in, one JSON line out, in the
//! form of the Model Context Protocol, so that an AI program that exists today
//! can use it. Every tool is made at that moment from what the parts say about
//! themselves. A helper sees only what the owner allowed it.

use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value as Json};

use crate::sheet::{self, Ability, Action, Effect, Value};
use crate::{allowed, Abilities, Book, Trouble, Who};

/// The version of the protocol that these answers follow.
const PROTOCOL: &str = "2025-06-18";
/// The one field that Home adds: which of several parts to use.
const WHICH: &str = "which";

/// Why, the owner reads with `elastos abilities list`.
const NOTHING_NOW: &str = "This Home gives no tools now.";

pub struct Tools {
    home: Arc<Abilities>,
    who: Who,
}

/// One tool: an action of an ability, and the parts of this helper that do it.
struct Tool<'a> {
    name: String,
    ability: &'a Ability,
    action: &'a Action,
    /// Handles and labels.
    parts: Vec<(&'a str, &'a str)>,
}

fn tools<'a>(book: &'a Book, who: &'a Who) -> Vec<Tool<'a>> {
    let mut tools: Vec<Tool> = Vec::new();
    for (permission, ability) in allowed(book, who) {
        for name in &permission.actions {
            let Some(action) = ability.action(name) else {
                continue;
            };
            let part = (permission.handle.as_str(), permission.label.as_str());
            if let Some(tool) = tools
                .iter_mut()
                .find(|tool| tool.ability == ability && tool.action.name == *name)
            {
                tool.parts.push(part);
                continue;
            }
            // Two different abilities may have the same name.
            let plain = format!("{}_{}", ability.name, name);
            let numbered = (2..).map(|number| format!("{plain}_{number}"));
            let mut names = std::iter::once(plain.clone()).chain(numbered);
            let name = names
                .find(|name| tools.iter().all(|tool| tool.name != *name))
                .expect("numbers do not end");
            tools.push(Tool {
                name,
                ability,
                action,
                parts: vec![part],
            });
        }
    }
    tools
}

impl Tool<'_> {
    fn describe(&self) -> Json {
        let mut shape = sheet::schema(&self.action.takes);
        let names: Vec<_> = self
            .parts
            .iter()
            .map(|(handle, label)| format!("{handle} is {label}"))
            .collect();
        let handles: Vec<_> = self.parts.iter().map(|(handle, _)| handle).collect();
        shape["properties"][WHICH] = json!({
            "type": "string", "enum": handles,
            "description": format!("Which one to use. {}.", names.join(", ")),
        });
        if self.parts.len() > 1 {
            shape["required"]
                .as_array_mut()
                .expect("a list")
                .push(json!(WHICH));
        }
        let looks = self.action.effect == Effect::Looks;
        json!({
            "name": self.name,
            "title": format!("{}: {}", self.ability.title(), self.action.name.replace('-', " ")),
            "description": format!("{} {}", self.ability.about, self.action.about),
            "inputSchema": shape,
            "annotations": {"readOnlyHint": looks, "destructiveHint": !looks},
        })
    }
}

impl Tools {
    pub fn new(home: Arc<Abilities>, name: &str) -> Result<Self, String> {
        Ok(Self {
            home,
            who: format!("agent:{name}").parse()?,
        })
    }

    /// The answer to one line, or nothing when the line wants none.
    pub fn answer(&self, line: &str) -> Option<String> {
        let failed = |id: Json, code: i32, message: &str| {
            Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
                    .to_string(),
            )
        };
        let Ok(question) = serde_json::from_str::<Json>(line) else {
            return failed(Json::Null, -32700, "this is no JSON");
        };
        let id = question.get("id").cloned()?;
        let nothing = json!({});
        let params = question.get("params").unwrap_or(&nothing);
        let result = match question["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "elastos-abilities", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "The tools are what the owner of this Home lets you use now. The list can change.",
            }),
            "ping" => json!({}),
            "tools/list" => {
                let Ok(book) = self.home.book() else {
                    return failed(id, -32603, NOTHING_NOW);
                };
                let list: Vec<_> = tools(&book, &self.who).iter().map(Tool::describe).collect();
                json!({"tools": list})
            }
            "tools/call" => {
                let nothing = Map::new();
                let input = params["arguments"].as_object().unwrap_or(&nothing);
                match self.call(params["name"].as_str().unwrap_or_default(), input) {
                    Ok(content) => json!({"content": content, "isError": false}),
                    Err(why) => {
                        json!({"content": [{"type": "text", "text": why}], "isError": true})
                    }
                }
            }
            _ => return failed(id, -32601, "Home does not know this method"),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
    }

    fn call(&self, name: &str, arguments: &Map<String, Json>) -> Result<Vec<Json>, String> {
        let book = self.home.book().map_err(|_| NOTHING_NOW)?;
        let tools = tools(&book, &self.who);
        let tool = tools
            .iter()
            .find(|tool| tool.name == name)
            .ok_or("There is no such tool now. Ask for the list again.")?;
        let mut arguments = arguments.clone();
        let handle = match (arguments.remove(WHICH), &tool.parts[..]) {
            (Some(which), _) => which.as_str().unwrap_or_default().to_string(),
            (None, [(only, _)]) => only.to_string(),
            (None, _) => return Err(format!("There are several. Say {WHICH} one.")),
        };
        let input = sheet::from_json(&tool.action.takes, &arguments)?;
        let given = self
            .home
            .use_it(&self.who, &handle, &tool.action.name, input)
            .map_err(|trouble| match trouble {
                Trouble::NotAllowed => "The owner of this Home has not allowed this.".to_string(),
                Trouble::Unknown => "There is no such action.".to_string(),
                Trouble::WrongInput => {
                    "The input does not fit the description of this tool.".to_string()
                }
                Trouble::NoAnswer => "It gave no answer.".to_string(),
            })?;
        Ok(given
            .iter()
            .map(|entry| match &entry.value {
                Value::Picture(bytes) => json!({"type": "image", "mimeType": "image/png", "data": STANDARD.encode(bytes)}),
                _ => {
                    let one = sheet::to_json(std::slice::from_ref(entry));
                    json!({"type": "text", "text": format!("{}: {}", entry.name, one[&entry.name])})
                }
            })
            .collect())
    }
}
