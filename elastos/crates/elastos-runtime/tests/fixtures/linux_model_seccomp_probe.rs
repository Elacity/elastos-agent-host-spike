// Stand-in model provider for the Linux model-provider launch route test. It
// answers each request line and records the kernel state it inherited in
// `<Init journal_dir>/observed`, one `name=value` line per observation:
// `provider_pid`, `inet_socket`, `unix_socket`, `connect`, `connections` and `hosted_socket`. Runtime reads the child's kernel status
// from /proc while it is alive; the provider has no prctl observation grant.
//
// Init selects the confined journal path. The probe publishes the complete
// report before it acknowledges Init. It is built with bare `rustc`, so it
// reaches the kernel through raw syscalls.
use std::io::{self, BufRead as _, Write as _};

const SYS_SOCKET: i64 = if cfg!(target_arch = "x86_64") {
    41
} else {
    198
};
const SYS_CONNECT: i64 = if cfg!(target_arch = "x86_64") {
    42
} else {
    203
};
const SYS_FCNTL: i64 = if cfg!(target_arch = "x86_64") { 72 } else { 25 };
const SYS_CLOSE: i64 = if cfg!(target_arch = "x86_64") { 3 } else { 57 };
const AF_UNIX: i64 = 1;
const AF_INET: i64 = 2;
const SOCK_STREAM: i64 = 1;
const EACCES: i64 = 13;

#[cfg(target_arch = "x86_64")]
unsafe fn syscall(number: i64, a: i64, b: i64, c: i64, d: i64) -> i64 {
    let result: i64;
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack, preserves_flags)
        );
    }
    result
}

#[cfg(target_arch = "aarch64")]
unsafe fn syscall(number: i64, a: i64, b: i64, c: i64, d: i64) -> i64 {
    let result: i64;
    unsafe {
        std::arch::asm!(
            "svc 0",
            inlateout("x8") number => _,
            inlateout("x0") a => result,
            in("x1") b,
            in("x2") c,
            in("x3") d,
            options(nostack)
        );
    }
    result
}

/// A refused call reports `EACCES`; any other errno or an open socket reports
/// its number.
fn answer(number: i64, a: i64, b: i64) -> String {
    let result = unsafe { syscall(number, a, b, 0, 0) };
    if result >= 0 {
        unsafe { syscall(SYS_CLOSE, result, 0, 0, 0) };
    }
    if result == -EACCES {
        "EACCES".to_string()
    } else {
        result.to_string()
    }
}

/// The kernel observations, each as `<name>=<value>`. The connection names no
/// open socket, so without the filter it reports another errno.
/// `connections` is the descriptor that Init names, which Runtime left open.
/// Only the first Init of a launch names it; the channel stays the same.
fn observations(init: &str, connections: &mut Option<i64>) -> String {
    if let Some(named) = init.split("\"runtime_connections\":").nth(1) {
        let digits = named.find(|c: char| !c.is_ascii_digit()).unwrap();
        *connections = Some(named[..digits].parse().unwrap());
    }
    let connections = connections.expect("the first Init names the channel");
    const F_GETFL: i64 = 3;
    format!(
        "provider_pid={}\ninet_socket={}\nunix_socket={}\nconnect={}\nconnections={}\n",
        std::process::id(),
        answer(SYS_SOCKET, AF_INET, SOCK_STREAM),
        answer(SYS_SOCKET, AF_UNIX, SOCK_STREAM),
        answer(SYS_CONNECT, -1, 0),
        unsafe { syscall(SYS_FCNTL, connections, F_GETFL, 0, 0) } >= 0,
    )
}

/// Notes this start in `<journal>/starts`. `<journal>/fail_starts` holds how many
/// starts fail, and at which question: "1 init", "9 status". With "9 hang" the
/// question for the status has no answer.
fn fails_at(journal: &std::path::Path) -> Option<String> {
    let wish = std::fs::read_to_string(journal.join("fail_starts")).ok()?;
    let (count, at) = wish.trim().split_once(' ').unwrap();
    let starts = journal.join("starts");
    let all = std::fs::read_to_string(&starts).unwrap_or_default() + "start\n";
    let fails = all.lines().count() <= count.parse().unwrap();
    std::fs::write(&starts, all).unwrap();
    fails.then(|| at.to_owned())
}

fn main() {
    let mut fails = None;
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut connections = None;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let reply = if line.contains("\"init\"") {
            // Runtime serializes these paths as plain strings in the scratch Home.
            let field = |key: &str| line.split_once(key).unwrap().1.split('"').nth(1).unwrap();
            let journal = std::path::Path::new(field("\"journal_dir\""));
            fails = fails_at(journal);
            if fails.as_deref() == Some("init") {
                return;
            }
            let hosted = field("\"runtime_hosted_socket\"");
            let pending = journal.join("observed.pending");
            std::fs::write(
                &pending,
                format!("{}hosted_socket={hosted}\n", observations(&line, &mut connections)),
            )
            .unwrap();
            std::fs::rename(pending, journal.join("observed")).unwrap();
            if journal.join("reject_init").exists() {
                r#"{"status":"error","code":"invalid","message":"test refusal"}"#
            } else {
                r#"{"status":"ok","data":{"provider":"model-provider","protocol_version":"elastos.model-provider/v1","offers_ready":1}}"#
            }
        } else if line.contains("\"status\"") {
            match fails.as_deref() {
                Some("hang") => continue,
                Some(_) => return,
                None => {}
            }
            r#"{"status":"ok","data":{"provider":"model-provider","protocol_version":"elastos.model-provider/v1"}}"#
        } else {
            r#"{"status":"ok"}"#
        };
        let _ = writeln!(stdout, "{reply}");
        let _ = stdout.flush();
        // Shutdown gets one ok and the probe leaves, so the test can observe a
        // dead child.
        if line.contains("\"shutdown\"") {
            return;
        }
    }
}
