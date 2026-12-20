use serde_json::{json, Value};
use std::{fs, process::Command};

#[test]
fn home_cli_reads_snapshot_and_writes_quit_without_requesting_capabilities() {
    let root = "localhost://Local/SharedByLocalUsersAndBots/Home/sessions/test";
    let dir = std::env::temp_dir().join(format!("home-cli-renderer-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();

    // Replay only the two resource replies on the renderer bridge. Terminal
    // input stays separate, just as it does when Home runs the capsule.
    let snapshot = json!({
        "version": "test", "user": "Alice", "runtime": {"running": true},
        "roots": [], "actions": []
    });
    let read = json!({"id": 1, "response": {
        "type": "resource_result", "result": {"content": snapshot.to_string()}
    }});
    let write = json!({"id": 2, "response": {"type": "ok"}});
    fs::write(dir.join("responses"), format!("{read}\n{write}\n")).unwrap();
    fs::write(dir.join("requests"), []).unwrap();
    fs::write(dir.join("input"), "q\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_home-cli"))
        .arg(root)
        .current_dir(&dir)
        .env_remove("ELASTOS_CARRIER_HOSTCALL")
        .env("ELASTOS_CARRIER_FIFOS", "responses,requests")
        .env("ELASTOS_HOME_TUI", "0")
        .stdin(fs::File::open(dir.join("input")).unwrap())
        .output()
        .unwrap();
    let requests = fs::read_to_string(dir.join("requests")).unwrap();
    fs::remove_dir_all(dir).unwrap();

    let mut calls: Vec<Value> = requests
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["request"].take())
        .collect();
    assert_eq!(calls.len(), 2, "{requests}");
    for (call, operation, file) in [
        (&calls[0], "read", "snapshot.json"),
        (&calls[1], "write", "intent.json"),
    ] {
        assert_eq!(call["type"], "resource_invoke");
        assert_eq!(call["operation"], operation);
        assert_eq!(call["uri"], format!("{root}/{file}"));
        assert_eq!(call["body"]["path"], call["uri"]);
        assert_eq!(call["token"], "");
    }
    let intent: Vec<u8> = serde_json::from_value(calls[1]["body"]["content"].take()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&intent).unwrap()["action"],
        "quit"
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Alice"));
}
