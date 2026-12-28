//! The built helper, started as Home starts it. This test is its parent.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const SOCKET: &str = "LOCAL_EXIT_ASKER_SOCKET";
const TARGET: &str = "LOCAL_EXIT_ASKER_TARGET";

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Asks for the target and returns what comes back until the helper hangs up.
fn ask(socket: &str, target: &str) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let open = format!(
        "{{\"schema\":\"elastos.exit.relay-open/v1\",\"stream_id\":\"stream:one\",\"target\":\"{target}\"}}\n"
    );
    let _ = stream.write_all(open.as_bytes());
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

#[test]
fn only_the_home_that_started_the_helper_gets_an_answer() {
    if let (Ok(socket), Ok(target)) = (std::env::var(SOCKET), std::env::var(TARGET)) {
        return print!("another program got [{}]", ask(&socket, &target));
    }
    let web = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = web.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for visit in web.incoming() {
            let _ = visit.unwrap().write_all(b"reached");
        }
    });
    let socket = format!("/tmp/elastos-asker-{}.sock", std::process::id());
    let config = format!(
        "{{\"schema\":\"elastos.browser.local-exit.config/v1\",\"relay_ipc_path\":\"{socket}\",\
         \"allowed_hosts\":[\"127.0.0.1\"],\"allowed_schemes\":[\"tcp\"],\"allowed_ports\":[{port}],\
         \"allow_private_targets\":true,\"replace_existing_socket\":true}}"
    );
    let mut helper = Helper(
        Command::new(env!("CARGO_BIN_EXE_browser-local-exit"))
            .env("ELASTOS_BROWSER_LOCAL_EXIT_CONFIG", config)
            .env("ELASTOS_BROWSER_LOCAL_EXIT_PARENT_EOF", "1")
            .env(
                "ELASTOS_BROWSER_LOCAL_EXIT_HOME",
                std::process::id().to_string(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut ready = String::new();
    BufReader::new(helper.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert!(ready.contains("local-exit.ready"), "{ready}");
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let target = format!("tcp://127.0.0.1:{port}");
    assert!(ask(&socket, &target).ends_with("reached"));
    let other = Command::new(std::env::current_exe().unwrap())
        .args(["--nocapture", "--test-threads=1"])
        .env(SOCKET, &socket)
        .env(TARGET, &target)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&other.stdout);
    assert!(said.contains("another program got []"), "{said}");
    let _ = std::fs::remove_file(&socket);
}
