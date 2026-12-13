//! Protocol-speaking provider used by the slice 10 rows.
//!
//! The test substitutes `@@PID_FILE@@` (a path inside its storage root, or
//! empty), `@@MODE@@` (the requested reply), and `@@STDERR_REPORT@@`
//! (a path inside the storage root, or empty) before compiling this file.
//!
//! The confined child's standard error is `/dev/null`, so a pid written there
//! would be discarded. When `@@PID_FILE@@` is set, the first stdin line is the
//! launched pid on the pipe this start owns. A protocol line means the start
//! did not send a pid; the probe still creates the file so the run is visible.

use std::io::{BufRead, Read, Write};

const PID_FILE: &str = "@@PID_FILE@@";
const MODE: &str = "@@MODE@@";
const STDERR_REPORT: &str = "@@STDERR_REPORT@@";

fn main() {
    if !STDERR_REPORT.is_empty() {
        use std::os::fd::FromRawFd;
        let mut stderr = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(2) });
        let mut buf = [0u8; 64];
        let n = Read::read(&mut *stderr, &mut buf).unwrap_or(0);
        let _ = Write::write_all(&mut *stderr, b"PROBE-STDERR");
        let mut record = n.to_string().into_bytes();
        record.push(b'\n');
        record.extend_from_slice(&buf[..n]);
        let _ = std::fs::write(STDERR_REPORT, record);
    }
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut lines = stdin.lock().lines();
    if MODE == "network" {
        use std::net::UdpSocket;
        use std::os::unix::net::UnixStream;

        assert!(lines.next().unwrap().unwrap().contains("\"op\":\"init\""));
        let base = std::path::Path::new(file!()).parent().unwrap();
        let root = base.join("root");
        let denied = |err: std::io::Error| err.kind() == std::io::ErrorKind::PermissionDenied;
        let inet = UdpSocket::bind("127.0.0.1:0").is_ok();
        let inet6 = UdpSocket::bind("[::1]:0").is_ok();
        let unix = UnixStream::connect(root.join("peer.sock")).is_err_and(denied);
        let outside = std::fs::File::open(base.join("outside")).is_err_and(denied);
        let result = format!("{inet} {inet6} {unix} {outside}");
        std::fs::write(root.join("result"), result).unwrap();
        println!("{{\"status\":\"ok\"}}");
        let shutdown = lines.next().unwrap().unwrap();
        assert!(shutdown.contains("\"op\":\"shutdown\""));
        println!("{{\"status\":\"ok\"}}");
        return;
    }
    if !PID_FILE.is_empty() {
        if let Some(Ok(line)) = lines.next() {
            if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) {
                let _ = std::fs::write(PID_FILE, &line);
            } else {
                let _ = std::fs::write(PID_FILE, b"ran");
                if reply(&line, &mut out) {
                    return;
                }
            }
        }
    }
    while let Some(Ok(line)) = lines.next() {
        if reply(&line, &mut out) {
            return;
        }
    }
}

fn reply(line: &str, out: &mut impl Write) -> bool {
    if MODE == "hang" {
        return false;
    }
    if line.contains("\"op\":\"init\"") {
        match MODE {
            "partial" => {
                out.write_all(b"{\"status\":\"ok\"}").unwrap();
                out.flush().unwrap();
                let base = std::path::Path::new(file!()).parent().unwrap();
                std::fs::write(base.join("root/partial"), b"sent").unwrap();
            }
            "oversize" => {
                out.write_all(&vec![b' '; 1_048_576]).unwrap();
                writeln!(out, "{{\"status\":\"ok\"}}").unwrap();
                out.flush().unwrap();
            }
            "reject_init" => {
                writeln!(
                    out,
                    "{{\"status\":\"error\",\"code\":\"invalid\",\"message\":\"refused\"}}"
                )
                .unwrap();
                out.flush().unwrap();
            }
            "ok" => {
                writeln!(out, "{{\"status\":\"ok\",\"data\":{{\"provider\":\"model-provider\",\"protocol_version\":\"elastos.model-provider/v1\",\"offers_ready\":1}}}}").unwrap();
                out.flush().unwrap();
            }
            other => panic!("unknown confined probe mode: {other}"),
        }
        false
    } else if line.contains("\"op\":\"shutdown\"") {
        writeln!(out, "{{\"status\":\"ok\"}}").unwrap();
        out.flush().unwrap();
        true
    } else {
        false
    }
}
