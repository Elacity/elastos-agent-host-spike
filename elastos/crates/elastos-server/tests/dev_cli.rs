//! End-to-end binary tests for `elastos dev <folder>` (WIRE-U18 unit 1).

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::timeout;

const BIN: &str = env!("CARGO_BIN_EXE_elastos");

fn no_banned(text: &str) {
    let low = text.to_ascii_lowercase();
    let bad = ["internet", "network", "carrier"]
        .iter()
        .any(|w| low.contains(w));
    assert!(!bad && !text.contains("DID"), "banned word in: {text}");
}

#[tokio::test]
async fn dev_binary_preview_refusals_and_clean_stop() {
    let run = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let init_app = |parent: &Path, name: &str| {
        let o = run(&["capsule", "init", name, "--dir", parent.to_str().unwrap()]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        parent.join(name)
    };
    let refused = |path: &Path, expected: &str| {
        let o = run(&["dev", path.to_str().unwrap(), "--no-open"]);
        assert!(
            !o.status.success(),
            "expected refusal for {}",
            path.display()
        );
        let (so, se) = (
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
        );
        let text = format!("{so}{se}");
        assert!(text.contains(expected), "{}: {text}", path.display());
        no_banned(&text);
    };

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let p = |name: &str| root.join(name);
    refused(&p("missing"), "does not exist");
    fs::write(p("plain.txt"), b"hi").unwrap();
    refused(&p("plain.txt"), "not a directory");
    fs::create_dir(p("empty")).unwrap();
    refused(&p("empty"), "missing capsule.json");
    fs::create_dir(p("docs")).unwrap();
    let doc_json = concat!(
        r#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"docs","#,
        r#""role":"content","type":"data","entrypoint":"README.md"}"#
    );
    fs::write(p("docs/capsule.json"), doc_json).unwrap();
    refused(&p("docs"), "role must be app");
    let managed = init_app(root, "managed-app");
    fs::write(managed.join("managed-install"), b"").unwrap();
    refused(&managed, "managed Home");
    let bad_dir = init_app(root, "bad-entry");
    let raw_manifest = fs::read_to_string(bad_dir.join("capsule.json")).unwrap();
    for bad in ["../outside.wasm", "/etc/passwd", "sub/./a.wasm", "a?b.wasm"] {
        let mut val: serde_json::Value = serde_json::from_str(&raw_manifest).unwrap();
        val["entrypoint"] = bad.into();
        fs::write(bad_dir.join("capsule.json"), val.to_string()).unwrap();
        refused(&bad_dir, "outside the app folder");
    }
    #[cfg(unix)]
    {
        let out = p("outside.txt");
        fs::write(&out, b"secret").unwrap();
        let linked = init_app(root, "linked-app");
        std::os::unix::fs::symlink(&out, linked.join("src/leak.rs")).unwrap();
        refused(&linked, "outside the app folder");
        fs::remove_file(linked.join("src/leak.rs")).unwrap();
        let moved = p("outside-capsule.json");
        fs::rename(linked.join("capsule.json"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, linked.join("capsule.json")).unwrap();
        refused(&linked, "outside the app folder");
    }

    let parent = p("Sam's app: v1");
    fs::create_dir_all(&parent).unwrap();
    let app = init_app(&parent, "notes-demo");
    let mut cmd = tokio::process::Command::new(BIN);
    cmd.args(["dev", app.to_str().unwrap(), "--no-open"])
        .stdin(Stdio::null());
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let base = timeout(Duration::from_secs(10), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            no_banned(&line);
            if let Some(pos) = line.find("http://127.0.0.1:") {
                return line[pos..].trim().to_string();
            }
        }
        panic!("elastos dev exited before printing a local preview address");
    })
    .await
    .expect("timed out waiting for preview address");
    let sha = elastos_server::dev_loader::verify_embedded_loader()
        .unwrap()
        .loader_sha256();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    for path in [
        "",
        "loader/home-frame.js",
        "loader/dev-shell.js",
        "loader/style.css",
    ] {
        let r = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        let h = r.headers();
        assert_eq!(h["x-elastos-loader-sha256"], sha);
        assert_eq!(h["cache-control"], "no-store");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert!(h.contains_key("content-security-policy"));
    }
    for item in "GET=api/dev/meta GET=api/dev/frame POST=api/dev/frame/press".split_whitespace() {
        let (m, path) = item.split_once('=').unwrap();
        let r = client
            .request(m.parse().unwrap(), format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 501, "{path}");
        let body = r.text().await.unwrap();
        assert!(
            body.contains("app code does not run inside this process"),
            "{body}"
        );
        no_banned(&body);
    }
    let bad = "host=evil.example:80 x-forwarded-for=203.0.113.9 forwarded=for=203.0.113.9 \
        origin=https://evil.example sec-fetch-site=cross-site";
    for item in bad.split_whitespace() {
        let (k, v) = item.split_once('=').unwrap();
        let r = client.get(&base).header(k, v).send().await.unwrap();
        assert_eq!(r.status(), 403, "{item}");
        assert_eq!(
            r.text().await.unwrap(),
            "Preview only accepts requests from this machine."
        );
    }
    for path in ["capsule.json", "src/lib.rs", "%2e%2e/capsule.json"] {
        assert_eq!(
            client
                .get(format!("{base}{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    #[cfg(unix)]
    {
        assert_eq!(
            unsafe { libc::kill(child.id().unwrap() as i32, libc::SIGINT) },
            0
        );
        let st = timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(st.success(), "expected exit 0 on SIGINT, got {st}");
        let mut rest = String::new();
        while let Some(l) = lines.next_line().await.unwrap() {
            rest.push_str(&l);
        }
        assert!(rest.contains("Preview stopped."), "{rest}");
        no_banned(&rest);
        assert!(client.get(&base).send().await.is_err());
    }
    #[cfg(not(unix))]
    let _ = child.kill().await;
}
