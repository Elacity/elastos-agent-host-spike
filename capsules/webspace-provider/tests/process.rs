//! The provider as Home runs it: one program, one request after the other.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Space {
    program: Child,
    asks: ChildStdin,
    answers: BufReader<ChildStdout>,
    folder: std::path::PathBuf,
}

impl Space {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("space-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut program = Command::new(env!("CARGO_BIN_EXE_webspace-provider"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let asks = program.stdin.take().unwrap();
        let answers = BufReader::new(program.stdout.take().unwrap());
        let mut space = Self {
            program,
            asks,
            answers,
            folder,
        };
        let base = space.folder.display().to_string();
        space.done(json!({"op": "init", "config": {"base_path": base}}));
        space.done(json!({
            "op": "mount", "moniker": "Team", "target_uri": "local://team", "readonly": false,
        }));
        space
    }

    fn ask(&mut self, mut request: Value) -> Value {
        if let Some(name) = request["path"].as_str() {
            request["path"] = json!(format!("localhost://WebSpaces/Team/{name}"));
            request["token"] = json!("");
        }
        writeln!(self.asks, "{request}").unwrap();
        let mut answer = String::new();
        self.answers.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    fn done(&mut self, request: Value) -> Value {
        let answer = self.ask(request.clone());
        assert_eq!(answer["status"], "ok", "{request}: {answer}");
        answer["data"].clone()
    }

    fn write(&mut self, name: &str, text: &str) {
        self.done(json!({"op": "write", "path": name, "content": text.as_bytes()}));
    }

    fn id(&mut self, name: &str) -> Value {
        let id = self.done(json!({"op": "stat", "path": name}))["object_id"].clone();
        // What Library shows in the list is what it asks for later.
        let list = self.done(json!({"op": "list", "path": ""}));
        let listed = list.as_array().unwrap().iter();
        let listed = listed.filter(|entry| entry["name"] == name);
        assert_eq!(listed.map(|entry| &entry["object_id"]).next(), Some(&id));
        id
    }

    fn holds(&mut self, name: &str) -> String {
        let read = self.done(json!({"op": "read", "path": name}));
        let bytes = serde_json::from_value(read["content"].clone()).unwrap();
        String::from_utf8(bytes).unwrap()
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// The question named a file. A folder, or a later file of the same size and
/// second, has that name when the answer comes.
#[test]
fn a_delete_takes_only_the_object_that_was_seen() {
    let mut space = Space::new("delete");
    space.write("Draft", "one");
    let old = space.id("Draft");
    let delete = |id: &Value| json!({"op": "delete", "path": "Draft", "if_object": id});

    space.write("Draft", "two");
    assert_eq!(space.ask(delete(&old))["code"], "stale_object");
    assert_eq!(space.holds("Draft"), "two");

    let now = space.id("Draft");
    space.done(delete(&now));
    space.done(json!({"op": "mkdir", "path": "Draft"}));
    space.write("Draft/plan.txt", "work");
    for id in [&old, &now] {
        assert_eq!(space.ask(delete(id))["code"], "stale_object");
    }
    // Library asks for no more than one object.
    let folder = space.id("Draft");
    assert_eq!(space.ask(delete(&folder))["code"], "delete_failed");
    assert_eq!(space.holds("Draft/plan.txt"), "work");
}

/// The question named a file. It went, and one with the same content came, all
/// in one second.
#[test]
fn a_file_with_the_same_content_is_another_file() {
    let mut space = Space::new("same");
    space.write("plan.txt", "notes");
    for _ in 0..5 {
        let old = space.id("plan.txt");
        assert_eq!(space.id("plan.txt"), old, "a look changes nothing");
        space.done(json!({"op": "delete", "path": "plan.txt", "if_object": old}));
        space.write("plan.txt", "notes");
        let late = json!({"op": "delete", "path": "plan.txt", "if_object": old});
        assert_eq!(space.ask(late)["code"], "stale_object");
        assert_eq!(space.holds("plan.txt"), "notes");
    }
}

#[test]
fn a_new_file_takes_no_name_that_is_there_and_a_save_only_the_file_that_was_seen() {
    let mut space = Space::new("write");
    let new =
        |name: &str| json!({"op": "write", "path": name, "content": [1], "create_only": true});
    space.done(new("Report.txt"));
    assert_eq!(space.ask(new("Report.txt"))["code"], "name_taken");
    space.done(json!({"op": "mkdir", "path": "Notes"}));
    assert_eq!(space.ask(new("Notes"))["code"], "name_taken");
    space.done(json!({"op": "index", "moniker": "Team", "entries": [{"path": "Far/away.txt", "kind": "file"}]}));
    for name in ["Far", "Far/away.txt"] {
        assert_eq!(space.ask(new(name))["code"], "name_taken", "{name}");
    }

    let old = space.id("Report.txt");
    space.write("Report.txt", "b");
    let save = json!({"op": "write", "path": "Report.txt", "content": [2], "if_object": old});
    assert_eq!(space.ask(save.clone())["code"], "stale_object");
    assert_eq!(space.holds("Report.txt"), "b");
    let mut save = save;
    save["if_object"] = space.id("Report.txt");
    space.done(save);
    assert_eq!(space.holds("Report.txt"), "\u{2}");
}

/// While the tables can be neither written nor read, a Space is not shown as an
/// empty one or as one with the change. Later it is there as it was.
#[test]
fn a_change_that_failed_is_not_shown_and_what_was_there_stays() {
    let mut space = Space::new("unread");
    space.write("plan.txt", "notes");
    let mounts = json!({"op": "mounts"});
    let before = space.done(mounts.clone());
    let tables = space.folder.join("ElastOS/SystemServices/WebSpaces");
    let aside = space.folder.join("aside");
    std::fs::rename(&tables, &aside).unwrap();
    std::fs::write(&tables, "").unwrap();

    let other = json!({"op": "mount", "moniker": "Other", "target_uri": "local://other"});
    assert_eq!(space.ask(other.clone())["code"], "mount_failed");
    let list = json!({"op": "list", "path": ""});
    for request in [&list, &mounts, &other] {
        assert_eq!(
            space.ask(request.clone())["code"],
            "read_failed",
            "{request}"
        );
    }
    space.done(json!({"op": "ping"}));

    std::fs::remove_file(&tables).unwrap();
    std::fs::rename(&aside, &tables).unwrap();
    assert_eq!(space.done(mounts), before);
    assert_eq!(space.holds("plan.txt"), "notes");
    space.done(other);
}
