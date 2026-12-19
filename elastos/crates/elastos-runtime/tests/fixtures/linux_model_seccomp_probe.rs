// Stand-in model provider for the Linux model-provider launch route test. It
// answers each request line and records the kernel state it inherited in
// `<Init journal_dir>/observed`, one `name=value` line per observation:
// `provider_pid`, `inet_socket` and `hosted_socket`. Runtime reads the child's kernel status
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
const SYS_CLOSE: i64 = if cfg!(target_arch = "x86_64") { 3 } else { 57 };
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

/// The three kernel observations, each as `<name>=<value>`. A refused AF_INET
/// socket reports `EACCES`; any other errno or an open socket reports its number.
fn observations() -> String {
    let fd = unsafe { syscall(SYS_SOCKET, AF_INET, SOCK_STREAM, 0, 0) };
    if fd >= 0 {
        unsafe { syscall(SYS_CLOSE, fd, 0, 0, 0) };
    }
    let inet = if fd == -EACCES {
        "EACCES".to_string()
    } else {
        fd.to_string()
    };
    format!("provider_pid={}\ninet_socket={inet}\n", std::process::id())
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let reply = if line.contains("\"init\"") {
            // Runtime serializes these paths as plain strings in the scratch Home.
            let field = |key: &str| line.split_once(key).unwrap().1.split('"').nth(1).unwrap();
            let journal = std::path::Path::new(field("\"journal_dir\""));
            let hosted = field("\"runtime_hosted_socket\"");
            let pending = journal.join("observed.pending");
            std::fs::write(
                &pending,
                format!("{}hosted_socket={hosted}\n", observations()),
            )
            .unwrap();
            std::fs::rename(pending, journal.join("observed")).unwrap();
            if journal.join("reject_init").exists() {
                r#"{"status":"error","code":"invalid","message":"test refusal"}"#
            } else {
                r#"{"status":"ok","data":{"provider":"model-provider","protocol_version":"elastos.model-provider/v1","offers_ready":1}}"#
            }
        } else if line.contains("\"status\"") {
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
