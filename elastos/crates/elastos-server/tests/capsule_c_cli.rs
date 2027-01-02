//! Apps in C (`c_apps`, off by default): the loader that every such app brings,
//! its C library, and a maker's way from `capsule init` to an app that runs.
#![cfg(unix)]

use elastos_common::test_process::TestCommand as _;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use elastos_module_record as record;
use record::{ModuleLoadError, ModuleRecordError as Wrong};
use serde_json::Value;

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "../../elastos-module-record/tests/starts/mod.rs"]
mod starts;

const WAIT: Duration = Duration::from_secs(60);

fn capsule_c() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../capsule-c")
}

/// Compile C with this computer's own compiler, which Rust needs too.
fn native(folder: &Path, name: &str, sources: &[&str], flags: &[&str]) -> PathBuf {
    let program = folder.join(name);
    let built = Command::new("cc")
        .current_dir(capsule_c())
        .args(["-std=c11", "-O1", "-D_DEFAULT_SOURCE", "-D_DARWIN_C_SOURCE"])
        .args(flags)
        .arg("-o")
        .arg(&program)
        .args(sources)
        .arg("-lm")
        .test_output()
        .unwrap();
    assert!(built.status.success(), "{}", text(&built));
    program
}

fn text(output: &Output) -> String {
    let [out, err] = [&output.stdout, &output.stderr].map(|bytes| String::from_utf8_lossy(bytes));
    format!("{out}\n{err}")
}

// ---- The loader ----

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
}

/// The loader inside every app in C decides exactly as the one of Home does,
/// and names the same part.
#[test]
fn the_loader_in_c_refuses_what_the_loader_of_home_refuses() {
    let folder = tempfile::tempdir().unwrap();
    let sources = ["tests/loader_check.c", "src/check.c", "src/ed25519.c"];
    let loader = native(
        folder.path(),
        "loader",
        &sources,
        &["-Wall", "-Wextra", "-Werror"],
    );
    let starts = starts::starts();
    let mut input = (starts.len() as u32).to_le_bytes().to_vec();
    for start in &starts {
        put(&mut input, &start.program);
        input.extend((start.files.len() as u32).to_le_bytes());
        for (name, bytes) in &start.files {
            put(&mut input, name.as_bytes());
            put(&mut input, bytes);
        }
        input.extend((start.makers.len() as u32).to_le_bytes());
        for maker in &start.makers {
            put(&mut input, maker.as_bytes());
        }
    }
    fs::write(folder.path().join("starts"), input).unwrap();
    let mut child = Command::new(loader)
        .stdin(fs::File::open(folder.path().join("starts")).unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = elastos_common::test_process::finish(&mut child, None).unwrap();
    assert!(output.status.success(), "{}", text(&output));
    let said = String::from_utf8(output.stdout).unwrap();
    let said: Vec<_> = said.lines().collect();
    assert_eq!(said.len(), starts.len());

    let mut seen = BTreeMap::new();
    for (start, said) in starts.iter().zip(said) {
        let makers: Vec<_> = start.makers.iter().map(String::as_str).collect();
        let home =
            record::load_signed_wasm_dependencies(&start.program, start.files.clone(), &makers);
        let same_words = match &home {
            Ok(_) => true,
            Err(ModuleLoadError::Record(wrong)) => matches!(
                wrong,
                Wrong::NotWasm
                    | Wrong::MissingRecordSection
                    | Wrong::DuplicateRecordSection
                    | Wrong::EmptyTrustedCreatorSet
                    | Wrong::OversizeRecord
                    | Wrong::UntrustedCreator
                    | Wrong::BadSignature
                    | Wrong::ModuleHashMismatch
            ),
            Err(_) => true,
        };
        let home = home.map_or_else(|why| why.to_string(), |_| "ok".to_string());
        assert_eq!(
            home == "ok",
            said == "ok",
            "{}: {home} and {said}",
            start.what
        );
        if same_words {
            assert_eq!(home, said, "{}", start.what);
        }
        *seen.entry(said.to_owned()).or_insert(0) += 1;
    }
    // Each refusal was really asked for.
    for wanted in [
        "ok",
        "missing dependency: sums-2",
        "extra dependency: else",
        "duplicate supplied dependency: words",
        "dependency hash mismatch: words",
        "dependency hash mismatch: sums-2",
        "untrusted creator",
        "bad signature",
        "module hash mismatch",
        "missing module record section",
        "record refused",
    ] {
        assert!(seen.contains_key(wanted), "{wanted} is not in {seen:?}");
    }
    assert_eq!(seen["ok"], 16);
}

/// The C library of an app and the one of this computer give the same answers.
#[test]
fn the_c_library_answers_as_this_computers_own() {
    let folder = elastos_common::ProgramDir::new().unwrap();
    let check = native(
        folder.path(),
        "libc",
        &["tests/libc_check.c"],
        &["-fno-builtin", "-w"],
    );
    let output = Command::new(check).test_output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        text(&output).contains(" checks, 0 wrong"),
        "{}",
        text(&output)
    );
}

// ---- A maker's way ----

/// A person with the program and the app worker installed, in a home of their own.
struct Maker {
    root: tempfile::TempDir,
    _program: elastos_common::ProgramDir,
    elastos: PathBuf,
}

impl Maker {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let program = elastos_common::ProgramDir::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        for folder in ["home", "tmp"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        // Alone in its folder: beside the built one is a worker that nobody installed.
        fs::set_permissions(program.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let elastos = program.path().join("elastos");
        let bytes = fs::read(env!("CARGO_BIN_EXE_elastos")).unwrap();
        app_worker::write_from_child(&elastos, bytes, 0o700);
        let data = root.path().join(if cfg!(target_os = "macos") {
            "home/Library/Application Support/elastos"
        } else {
            "home/data/elastos"
        });
        app_worker::install_binary(&data);
        // No signed release names that worker, as in a Home built from source.
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        Self {
            root,
            _program: program,
            elastos,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, folder: &str, args: &[&str]) -> Command {
        let mut command = Command::new(&self.elastos);
        let home = std::env::var("HOME").unwrap();
        let rustup = std::env::var("RUSTUP_HOME").unwrap_or_else(|_| format!("{home}/.rustup"));
        command
            .args(args)
            .current_dir(self.path(folder))
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("home/data"))
            .env("TMPDIR", self.path("tmp"))
            .env("RUSTUP_HOME", rustup)
            .stdin(Stdio::null());
        command
    }

    fn runs(&self, folder: &str, args: &[&str]) -> String {
        let output = self.command(folder, args).test_output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", text(&output));
        String::from_utf8(output.stdout).unwrap()
    }

    fn refuses(&self, folder: &str, args: &[&str]) -> String {
        let output = self.command(folder, args).test_output().unwrap();
        assert!(!output.status.success(), "{args:?}: {}", text(&output));
        text(&output)
    }

    /// The preview of an app that fails at its start says why. It ends with that, or, on
    /// a computer where nothing came within five seconds, it says so, stays open for the
    /// maker with the reason, and ends when they stop it.
    fn preview_fails(&self, folder: &str, reason: &str) {
        let mut child = self
            .command(folder, &["capsule", "dev", "--no-open", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || lines.map_while(Result::ok).try_for_each(|it| tell.send(it)));
        let end = Instant::now() + WAIT;
        let mut said = String::new();
        while !said.contains(reason) {
            match told.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(line) => said = said + &line + "\n",
                Err(why) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{reason}: {why}: {said}");
                }
            }
        }
        let stays = said.contains("The app has not shown a screen yet.");
        if stays {
            assert!(child.try_wait().unwrap().is_none(), "{said}");
            // SAFETY: `child` was not waited for, so its id still names it.
            assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
        }
        let output = elastos_common::test_process::finish(&mut child, None).unwrap();
        assert_eq!(output.status.success(), stays, "{said}{}", text(&output));
        assert_eq!(output.stdout.is_empty(), !stays, "{said}{}", text(&output));
    }

    fn json(&self, folder: &str, args: &[&str]) -> Value {
        serde_json::from_str(&self.runs(folder, args)).unwrap()
    }
}

/// `elastos capsule dev`, used as its page uses it.
struct Preview {
    child: Child,
    url: String,
    client: reqwest::blocking::Client,
    app: String,
    token: String,
}

impl Preview {
    fn start(maker: &Maker, folder: &str) -> Self {
        let mut child = maker
            .command(folder, &["capsule", "dev", "--no-open", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        if line.is_empty() {
            let output = elastos_common::test_process::finish(&mut child, None).unwrap();
            panic!("{}", text(&output));
        }
        let said: Value = serde_json::from_str(&line).unwrap();
        let url = said["url"].as_str().unwrap().to_owned();
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let meta = client.get(format!("{url}/api/dev/meta")).send().unwrap();
        let meta: Value = meta.json().unwrap();
        Self {
            child,
            url,
            client,
            app: meta["capsule_id"].as_str().unwrap().into(),
            token: meta["csrf_token"].as_str().unwrap().into(),
        }
    }

    /// The first screen after `revision` that has `words` on it.
    fn screen(&self, words: &str, revision: u64) -> u64 {
        let end = Instant::now() + WAIT;
        loop {
            let frame = self.client.get(format!("{}/api/dev/frame", self.url));
            let frame = frame.send().unwrap().text().unwrap();
            let now = serde_json::from_str::<Value>(&frame).unwrap()["revision"]
                .as_u64()
                .unwrap();
            if now > revision && frame.contains(words) {
                return now;
            }
            assert!(Instant::now() < end, "never saw {words}: {frame}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn sends(&self, kind: &str, revision: u64, action: &str, more: Value) {
        let mut body = serde_json::json!({"app": self.app, "revision": revision, "action": action});
        let extra = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(extra);
        let answer = self
            .client
            .post(format!("{}/api/dev/frame/{kind}", self.url))
            .header("x-elastos-dev-token", &self.token)
            .json(&body)
            .send()
            .unwrap();
        assert_eq!(answer.status(), 204, "{kind} {action}");
    }

    fn ends(mut self) {
        // SAFETY: `child` was not waited for, so its id still names it.
        assert_eq!(
            unsafe { libc::kill(self.child.id() as i32, libc::SIGINT) },
            0
        );
        let end = Instant::now() + WAIT;
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the preview did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn change(file: &Path, from: &str, to: &str) {
    let before = fs::read_to_string(file).unwrap();
    assert!(before.contains(from), "{from}");
    fs::write(file, before.replace(from, to)).unwrap();
}

/// The whole way with the starter app and its part. A computer whose compiler
/// cannot write WebAssembly shows the refusal instead: `init` and `build` say
/// what to install.
#[test]
fn a_maker_writes_an_app_in_c_with_a_part_and_uses_it() {
    let maker = Maker::new();
    let init = |name: &'static str| ["capsule", "init", name, "--language", "c", "--with-part"];
    let off = maker.refuses("tmp", &init("hello"));
    assert!(off.contains("elastos config set c_apps true"), "{off}");
    assert_eq!(fs::read_dir(maker.path("tmp")).unwrap().count(), 0);
    maker.runs(".", &["config", "set", "c_apps", "true"]);
    let said = maker.runs(".", &init("hello"));
    assert!(said.contains("  cd hello\n"), "{said}");
    let build = ["capsule", "build", "--json"];

    let has_tools = maker_has_tools(&maker);
    if let Err(missing) = has_tools {
        assert!(said.contains(&missing), "{said}");
        let refusal = maker.refuses("hello", &build);
        assert!(refusal.contains(&missing), "{refusal}");
        assert!(!maker.path("hello/dist/bundle").exists());
        println!("this computer cannot build C for ElastOS: {missing}");
        return;
    }

    // Build: a clean bundle with the part, and the record of what was built.
    let built = maker.json("hello", &build);
    let bundle = maker.path("hello/dist/bundle");
    let part = bundle.join("modules/words.wasm");
    assert!(part.is_file() && bundle.join("hello.component.wasm").is_file());
    let lock: Value =
        serde_json::from_slice(&fs::read(maker.path("hello/c.lock")).unwrap()).unwrap();
    assert_eq!(lock["schema"], "elastos.c-lock/v1");
    let named = lock["programs"].as_object().unwrap();
    assert_eq!(named.keys().collect::<Vec<_>>(), ["parts/words/src", "src"]);
    // The same source gives the same app, and the switch counts for a build too.
    let again = ["capsule", "build", "--replace", "--json"];
    assert_eq!(
        maker.json("hello", &again)["bundle_cid"],
        built["bundle_cid"]
    );
    maker.runs(".", &["config", "set", "c_apps", "false"]);
    assert!(maker.refuses("hello", &again).contains("c_apps true"));
    maker.runs(".", &["config", "set", "c_apps", "true"]);
    let hermetic = maker.refuses("hello", &["capsule", "build", "--replace", "--hermetic"]);
    assert!(hermetic.contains("has no compiler for it"), "{hermetic}");

    // Sign, and use the app: the text goes through the loader to the part and back.
    maker.runs("hello", &["capsule", "sign"]);
    let shown = Preview::start(&maker, "hello");
    let first = shown.screen("Send words to the part", 0);
    let text = "three small \u{1F34E} words";
    shown.sends("submit", first, "ask", serde_json::json!({ "text": text }));
    let second = shown.screen("The part read 4 words: ", first);
    shown.sends(
        "submit",
        second,
        "ask",
        serde_json::json!({ "text": "one" }),
    );
    shown.screen("The part read 1 word: ", second);
    shown.ends();

    // A Home that hands the app another part, one that would run, is refused by
    // the app itself.
    let good = fs::read(&part).unwrap();
    let longer = [good.as_slice(), &[0, 2, 1, b'x']].concat();
    for (handed, words) in [
        (&good, "The part read 1 word: "),
        (&longer, "denied: dependency hash mismatch: words"),
    ] {
        let shown = given_by_home(&bundle, &good, handed);
        assert!(shown.contains(words), "{words}: {shown}");
    }

    // A part that is not the one that was signed never runs.
    let mut other = good.clone();
    *other.last_mut().unwrap() ^= 1;
    fs::write(&part, other).unwrap();
    let refusal = maker.refuses("hello", &["capsule", "dev", "--no-open", "--json"]);
    assert!(
        refusal.contains("bundle_part_changed") && refusal.contains("\"words\""),
        "{refusal}"
    );
    fs::write(&part, good).unwrap();

    // What a C maker gets wrong is said in words, and the last build stays.
    let source = maker.path("hello/src/app.c");
    let whole = fs::read_to_string(&source).unwrap();
    let record = maker.path("hello/c.lock");
    let previous = fs::read(&record).unwrap();
    let pictures = maker.path("hello/screenshots");
    fs::create_dir_all(&pictures).unwrap();
    fs::write(pictures.join("1.png"), b"broken").unwrap();
    fs::write(&source, format!("{whole}\n/* changed input */\n")).unwrap();
    let refusal = maker.refuses("hello", &again);
    assert!(refusal.contains("screenshots/1.png"), "{refusal}");
    assert_eq!(fs::read(&record).unwrap(), previous);
    fs::write(&source, &whole).unwrap();
    fs::remove_file(pictures.join("1.png")).unwrap();
    for (from, to, words) in [
        ("return 0;", "return pow(2, 3);", "pow"),
        ("int main(void)", "int start(void)", "no main"),
        (
            "#include <string.h>",
            "#include <stdlib.h>\nint fopen(int);\nint more(void) { return fopen(1); }",
            "strncpy",
        ),
        (
            "#include <string.h>",
            "#include \"/etc/hosts\"",
            "the C compiler stopped",
        ),
        (
            "static char text",
            "const char *day = __DATE__; static char text",
            "the C compiler stopped",
        ),
    ] {
        change(&source, from, to);
        let refusal = maker.refuses("hello", &again);
        assert!(refusal.contains(words), "{to}: {refusal}");
        fs::write(&source, &whole).unwrap();
    }
    assert_eq!(
        maker.json("hello", &again)["bundle_cid"],
        built["bundle_cid"]
    );

    // An app that calls what its manifest does not name is told the line to add.
    let manifest = maker.path("hello/capsule.json");
    let named = fs::read_to_string(&manifest).unwrap();
    let mut less: Value = serde_json::from_str(&named).unwrap();
    let pins = less["wit_interfaces"].as_object_mut().unwrap();
    pins.remove("elastos:modules@0.1").unwrap();
    fs::write(&manifest, less.to_string()).unwrap();
    let refusal = maker.refuses("hello", &again);
    assert!(refusal.contains("\"elastos:modules@0.1\": \""), "{refusal}");
    fs::write(&manifest, named).unwrap();

    // Another reading of the same source is refused, whatever computer it comes from.
    let lock = maker.path("hello/c.lock");
    let recorded = fs::read_to_string(&lock).unwrap();
    let mut other: Value = serde_json::from_str(&recorded).unwrap();
    other["programs"]["src"]["program_sha256"] = "0".repeat(64).into();
    other["programs"]["src"]["compiler"] = "clang of another computer".into();
    fs::write(&lock, other.to_string()).unwrap();
    let refusal = maker.refuses("hello", &again);
    assert!(
        refusal.contains("another content ID") && refusal.contains("clang of another computer"),
        "{refusal}"
    );
    fs::write(&lock, recorded).unwrap();
}

/// The built app under a Home that checked the part `right` and then hands over
/// `handed`: its screen after a person sent it a word, or how it ended.
fn given_by_home(bundle: &Path, right: &[u8], handed: &[u8]) -> String {
    use elastos_compute::providers::{bus2_ui, ComponentProvider, ModuleBundle};
    use elastos_compute::{ComputeProvider, ResidentLifecycle};
    let program = fs::read(bundle.join("hello.component.wasm")).unwrap();
    let manifest = fs::read(bundle.join("capsule.json")).unwrap();
    let manifest = serde_json::from_slice(&manifest).unwrap();
    let (_, signed) = record::split_module_record(&program).unwrap();
    let signed: Value = serde_json::from_slice(signed).unwrap();
    let makers = vec![signed["creator_did"].as_str().unwrap().to_owned()];
    let words = |bytes: &[u8]| vec![("words".to_owned(), bytes.to_vec())];
    let parts = ModuleBundle::new(program.clone(), makers, words(right)).unwrap();
    let parts = parts.handing_over_instead(words(handed));
    let shown = async {
        let home = ComponentProvider::new();
        let app = home.load_admitted(program, manifest).await.unwrap();
        home.set_module_bundle(&app.id, parts).await.unwrap();
        let run = home.start_resident(&app).await.unwrap();
        let mut sent = false;
        loop {
            if let Some(ending) = run.outcome() {
                return ending.to_string();
            }
            if let Some(frame) = home.read_v2_frame(None, &app.id.0).await {
                let shown = String::from_utf8(bus2_ui::encode_frame(&frame)).unwrap();
                if shown.contains("The part read") {
                    home.stop(&app).await.unwrap();
                    return shown;
                }
                if !sent {
                    let sends = home.submit_v2_frame(None, &app.id.0, frame.revision, "ask", "one");
                    sends.await.unwrap();
                    sent = true;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let shown = runtime.block_on(async { tokio::time::timeout(WAIT, shown).await });
    shown.expect("the app answers or ends")
}

/// The tools as the program finds them, or its words for what is missing.
fn maker_has_tools(maker: &Maker) -> Result<(), String> {
    let tools = elastos_server::c_apps::tools(&maker.path("."));
    let tools = tools.map_err(|missing| missing.to_string())?;
    let mut out = std::io::stdout();
    writeln!(
        out,
        "{} and {}",
        tools.clang_version,
        tools.linker.display()
    )
    .unwrap();
    Ok(())
}

/// Every thing that a C app can draw, everything a person can do with it, and
/// every call that a preview answers or refuses.
#[test]
fn an_app_in_c_draws_everything_and_calls_home() {
    let maker = Maker::new();
    maker.runs(".", &["config", "set", "c_apps", "true"]);
    maker.runs(
        ".",
        &["capsule", "init", "hello", "--language", "c", "--with-part"],
    );
    if let Err(missing) = maker_has_tools(&maker) {
        // `a_maker_writes_an_app_in_c_with_a_part_and_uses_it` checks these words.
        println!("this computer cannot build C for ElastOS: {missing}");
        return;
    }
    let source = maker.path("hello/src/app.c");
    fs::copy(capsule_c().join("tests/every_call.c"), &source).unwrap();
    let built = maker.json("hello", &["capsule", "build", "--json"]);
    maker.runs("hello", &["capsule", "sign"]);
    let shown = Preview::start(&maker, "hello");
    let mut now = shown.screen("nothing yet", 0);
    let frame = shown.client.get(format!("{}/api/dev/frame", shown.url));
    let frame = frame.send().unwrap().text().unwrap();
    for drawn in [
        "Every call",
        "a < b",
        "two",
        "Size",
        "with a body",
        "ready",
        "Who is here",
        "Write a text",
        "Light",
        "green",
        "wrong parts",
        "Choose a file",
    ] {
        assert!(frame.contains(drawn), "{drawn} is not on {frame}");
    }
    let about = format!(
        "Home {}, app [{}], for [person:local:capsule-dev]",
        env!("CARGO_PKG_VERSION"),
        built["bundle_cid"].as_str().unwrap()
    );
    let long = format!("{}\u{1F34E}", "\u{e4}".repeat(400));
    for (kind, action, more, said) in [
        ("press", "clock", Value::Null, "slept well, chance differs"),
        ("press", "about", Value::Null, &*about),
        (
            "press",
            "refusals",
            Value::Null,
            "read -1 98 [the app does not hold this right, or it is over] \
             part -1 [the app has no part named none] \
             room -1 [the answer is larger than the room for it] \
             ask none [component bridge is not configured]",
        ),
        (
            "submit",
            "write",
            serde_json::json!({ "text": long }),
            &*format!("804 bytes: {long}"),
        ),
        (
            "change",
            "light",
            serde_json::json!({ "value": true }),
            "light is on",
        ),
        (
            "change",
            "colour",
            serde_json::json!({ "value": "green" }),
            "colour is green",
        ),
        (
            "change",
            "light",
            serde_json::json!({ "value": false }),
            "light is off",
        ),
        (
            "press",
            "wrong",
            Value::Null,
            "accepted; dependency hash mismatch: words; missing dependency: words; \
             extra dependency: rogue; ",
        ),
    ] {
        let more = if more.is_null() {
            serde_json::json!({})
        } else {
            more
        };
        shown.sends(kind, now, action, more);
        now = shown.screen(said, now);
    }
    shown.ends();

    // A screen that the library cannot send, and one that Home does not take, end
    // the app with the reason. So does an app that says itself that it failed.
    for (body, reason) in [
        (
            "for (int i = 0; i < 33; i++) ui_text(\"a\"); elastos_show();",
            "a screen has at most 32 things",
        ),
        ("ui_button(\"No Action\", \"a\"); elastos_show();", "action"),
        ("return 7;", "the app ended by itself"),
    ] {
        let program = format!(
            "#include <elastos.h>\nint main(void) {{ elastos_event event; {body} \
             while (elastos_next(&event)) {{}} return 0; }}\n"
        );
        fs::write(&source, program).unwrap();
        maker.runs("hello", &["capsule", "build", "--replace"]);
        maker.runs("hello", &["capsule", "sign"]);
        maker.preview_fails("hello", reason);
    }
}

/// A part's folder has C files in src/ or is a crate. One with neither is refused.
#[test]
fn a_part_folder_is_c_or_rust_and_never_a_guess() {
    let maker = Maker::new();
    maker.runs(".", &["config", "set", "c_apps", "true"]);
    maker.runs(
        ".",
        &["capsule", "init", "hello", "--language", "c", "--with-part"],
    );
    fs::remove_file(maker.path("hello/parts/words/src/words.c")).unwrap();
    let refusal = maker.refuses("hello", &["capsule", "build"]);
    assert!(
        refusal.contains("parts/words needs its own Cargo.toml"),
        "{refusal}"
    );
}
