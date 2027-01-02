//! Every screen as Home's page gets it, kept in `tests/screens.jsonl`. The
//! page test `scripts/sealed-assistant-screens.test.mjs` has Home's own page
//! draw them at desktop and at phone size.

use serde_json::{json, Value};

use crate::data::words;
use crate::home::*;
use crate::tests::{a_model, Kept, Room};

const FILE: &str = include_str!("../tests/screens.jsonl");
/// The time that the Home of these tests begins with.
const NOW: u64 = 1_766_000_000_000;

const ANSWER: &str = "# White that is warm\n\n**RAL 9010** has a little yellow in it, *RAL 9016* has none.\n\n\
- north: `9010`\n- south: ~~9010~~ `9016`\n\n| Room | White |\n| --- | --- |\n| Kitchen | 9010 |\n| Hall | 9016 |\n\n\
```python\ndef litres(area):\n    return area / 7\n```\n\n> Paint twice.\n\n[The table of colours](https://ela.city/colours)";

/// A home after some weeks.
fn lived_in() -> Kept {
    let message = |id: &str, role: &str, text: &str, back: u64| json!({ "id": id, "role": role, "text": text, "createdAt": NOW - back });
    let mut thought = message("a-1", "agent", ANSWER, 3_600_000);
    thought["thinking"] =
        json!("**Looking at the light**\n\nThe kitchen looks north, so the light is blue.");
    let mut asked = message("a-2", "user", "And for the hall?", 1_800_000);
    asked["parts"] =
        json!([{ "kind": "file", "name": "plan of the house.txt", "text": "Hall: 12 m2" }]);
    let chats = json!([
        { "id": "a", "title": "Paint for the kitchen", "mode": "chat", "updatedAt": NOW - 1_800_000, "tags": ["home"],
            "messages": [message("a-0", "user", "Which white is warm?", 3_610_000), thought, asked,
                message("a-3", "agent", "RAL 9016, because it has much light.", 1_790_000)] },
        { "id": "b", "title": "A roof that lasts for longer than the people who live under it and their children", "projectId": "p",
            "updatedAt": NOW - 86_400_000, "messages": [] },
        { "id": "c", "title": "Pinned one", "pinned": true, "updatedAt": NOW - 172_800_000, "messages": [] },
        { "id": "d", "title": "Old bills", "archived": true, "messages": [] },
    ]);
    Kept {
        models: json!([
            { "id": "model:q", "cid": "bafyq", "name": "Qwen", "where": "this-computer", "ready": true, "context": { "window": 32_768, "answer": 4_096 },
                "facts": [{ "term": "Runs on", "value": "This Home" }, { "term": "Cost", "value": "Nothing" }] },
            { "id": "hosted:x", "name": "Larger model", "where": "outside", "ready": false, "why": "It needs your yes.", "goes_to": "Studio Co" },
            { "id": "p", "name": "Painter", "makes": "image", "where": "outside", "ready": true, "goes_to": "Studio Co" },
        ]),
        agents: json!({ "on": true, "agents": [
            { "id": "agent:1", "name": "Mia", "active": true, "state": "running" },
            { "id": "agent:2", "name": "Bookkeeper", "active": false },
        ] }),
        inbox: json!([{ "id": "agent-plan-request:1", "app": "system", "kind": "agent_plan", "title": "Mia plans", "at": NOW - 60_000,
            "body": "1. Read the bills of this year.\n2. Write a list of them.", "answers": [{ "id": "yes", "label": "Allow" }] }]),
        document: json!({ "v": 1, "activeSessionId": "a", "projects": [{ "id": "p", "title": "House" }], "sessions": chats }),
        revision: 3,
        ..Kept::default()
    }
}

/// One screen in the words that Home's page gets.
fn view(room: &mut Room) -> Value {
    let screen = room.settle();
    let mut rows = serde_json::Map::new();
    for element in &screen {
        let Body::Rows(list) = &element.body else {
            continue;
        };
        let have = room.home.rows.get(&element.id);
        let have: Vec<_> = have.into_iter().flatten().collect();
        let part = json!({ "version": list.version, "rows": have });
        rows.insert(element.id.clone(), part);
    }
    let mut texts: Vec<Value> = Vec::new();
    for element in &screen {
        if let (Body::Editor(_), Some((revision, text))) =
            (&element.body, room.home.editors.get(&element.id))
        {
            texts
                .push(json!({ "id": element.id, "revision": revision, "text": text, "marks": [] }));
        }
    }
    let order: Vec<&String> = screen.iter().map(|element| &element.id).collect();
    json!({ "id": 0, "title": "Assistant", "order": order, "elements": screen, "rows": rows, "texts": texts })
}

type Scene = (&'static str, fn() -> Room);

const SCENES: &[Scene] = &[
    ("a conversation", || Room::with(lived_in())),
    ("the list on a phone", || {
        let mut room = Room::with(lived_in());
        room.tell(Happening::Left("room".into()));
        room
    }),
    ("an answer that is being written", || {
        let mut room = Room::with(lived_in());
        room.send("How many litres do I need?");
        room.hears("<think>**Doing the sum**\n\n24 / 7</think>About **four** litres");
        room.send("And for the ceiling?");
        room
    }),
    ("nobody knows how it ended", || {
        let mut room = Room::with(lived_in());
        room.send("How many litres do I need?");
        room.ends(Ending::Failed(Refused::new(Why::Timeout, "no answer")));
        room
    }),
    ("a yes is needed", || {
        let mut home = lived_in();
        home.models = json!([{ "id": "hosted:x", "name": "Larger model", "where": "outside", "ready": true, "goes_to": "Studio Co" }]);
        let mut room = Room::with(home);
        room.home.waits_for = Some("external-http-request:1".into());
        room.send("How many litres do I need?");
        room
    }),
    ("a file goes along", || {
        let mut room = Room::with(lived_in());
        let text = "The kitchen has 24 m2.\n";
        room.home.files.insert("f".into(), text.as_bytes().to_vec());
        let file = FileRef {
            grant: "f".into(),
            name: "a file with a very long name that nobody would write by hand.txt".into(),
            size: text.len() as u64,
            media_type: "text/plain".into(),
            may_change: false,
        };
        room.tell(Happening::FilesChosen("attach".into(), vec![file]));
        room.settle();
        room.write("question", "What does this say?");
        room
    }),
    ("a message read whole", || {
        let mut room = Room::with(lived_in());
        let keys = room.keys("messages");
        let answer = keys.iter().filter(|key| key.starts_with('m')).nth(1);
        room.row("messages", answer.unwrap(), "line-read");
        room
    }),
    ("a search", || {
        let mut room = Room::with(lived_in());
        room.write("find", "warm");
        room
    }),
    ("a name for a project", || {
        let mut room = Room::with(lived_in());
        room.press("new-project");
        room
    }),
    ("a long text", || {
        let mut room = Room::with(lived_in());
        room.press("write-long");
        room
    }),
    ("the models", || {
        let mut room = Room::with(lived_in());
        room.press("go-settings");
        room
    }),
    ("the instructions", || {
        let mut room = Room::with(lived_in());
        room.press("go-settings");
        room.tell(Happening::PageShown("settings".into(), "page-words".into()));
        room
    }),
    ("the agents", || {
        let mut room = Room::with(lived_in());
        room.press("go-agents");
        room
    }),
    ("what waits for a yes", || {
        let mut room = Room::with(lived_in());
        room.press("go-waiting");
        room
    }),
    ("pictures", || {
        let mut room = Room::with(lived_in());
        room.press("go-pictures");
        room.tell(Happening::Chosen("painter".into(), vec!["p".into()]));
        room.write("picture-words", "a red fox in the snow");
        room.press("make-picture");
        room.answers(r#"{"resource":"bafyfox","picture":"assistant/bafyfox"}"#);
        room
    }),
    ("an empty Home", || {
        Room::with(Kept {
            models: json!([]),
            ..Kept::default()
        })
    }),
    ("the first conversation", || {
        Room::with(Kept {
            models: a_model(),
            ..Kept::default()
        })
    }),
    ("a question that was changed", || {
        let mut room = Room::with(lived_in());
        let key = room.keys("messages")[0].clone();
        room.row("messages", &key, "line-edit");
        room.edits("Which white is cold?");
        room.later(3_000);
        room.again()
    }),
    ("the conversation alone", || {
        let mut room = Room::with(lived_in());
        room.press("list-away");
        room
    }),
    ("an answer with formulas", || {
        let mut home = lived_in();
        let text = "The circle of the lamp has $A = \\pi r^2$, so\n\n$$\\frac{\\sqrt{A}}{2} \\le \\sum_{i=1}^{n} x_i$$\n\nand $\\begin{pmatrix} 1 \\end{pmatrix}$ stays as it is.\n\n```sh\nls\n```";
        home.document["sessions"][0]["messages"][3]["text"] = json!(text);
        home.document["sessions"][0]["messages"][3]["turn"] =
            json!({ "startedAt": NOW - 12_000, "completedAt": NOW });
        home.document["sessions"][0]["messages"][2]["modelGot"] =
            json!({ "sent": 1_200, "of": 40_000 });
        Room::with(home)
    }),
    ("a wide table on a phone", || {
        let mut home = lived_in();
        let table = "| Room | What it needs | Why |\n|---|---|---|\n| Kitchen | A white with a little yellow | The light is blue |\n| Hall | RAL 9016 | It has much light |";
        home.document["sessions"][0]["messages"][3]["text"] = json!(table);
        let mut room = Room::with(home);
        room.tell(Happening::WindowShown(WindowWidth::Compact));
        room
    }),
    ("Home does not answer", || {
        let mut home = Kept {
            models: a_model(),
            ..Kept::default()
        };
        let said = "Home did not find your conversations just now.";
        home.no("get", Why::Unavailable, said);
        Room::with(home)
    }),
];

#[test]
fn the_screens_that_the_page_test_draws_are_those_of_this_app() {
    let mut now = String::new();
    for (name, make) in SCENES {
        let view = view(&mut make());
        now += &json!({ "scene": name, "view": view }).to_string();
        now.push('\n');
    }
    if now != FILE {
        // `cargo test drawn | sed -n 's/^SCREEN //p' > tests/screens.jsonl`
        for line in now.lines() {
            println!("SCREEN {line}");
        }
        panic!("tests/screens.jsonl has other screens; the ones of now are above");
    }
    let names: Vec<Value> = FILE
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|scene| words(scene.as_object().unwrap(), "scene").into())
        .collect();
    assert_eq!(names.len(), SCENES.len());
}
