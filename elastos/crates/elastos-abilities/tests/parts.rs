//! The example cameras, the app that uses them and a part that does everything
//! wrong, run as they are built: real programs in the real sandbox.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use elastos_abilities::program::Program;
use elastos_abilities::sandbox::{Answer, Ask, Done, Work};
use elastos_abilities::sheet::{Ability, Entry, Value};
use elastos_abilities::{
    fingerprint, Abilities, Boxes, Comes, Far, NoWay, Tools, Trouble, What, Who,
};
use serde_json::{json, Map, Value as Json};

/// Builds a project once in this run and gives its programs by name.
fn program(project: &str, name: &str) -> Vec<u8> {
    static BUILT: OnceLock<Mutex<std::collections::BTreeSet<String>>> = OnceLock::new();
    let at = Path::new(env!("CARGO_MANIFEST_DIR")).join(project);
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(project.replace(['.', '/'], "_"));
    let mut built = BUILT.get_or_init(Default::default).lock().unwrap();
    if !built.contains(project) {
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args([
            "build",
            "--release",
            "--locked",
            "--target",
            "wasm32-unknown-unknown",
            "--manifest-path",
        ]);
        cargo
            .arg(at.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", &target);
        for flags in [
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
        ] {
            cargo.env_remove(flags);
        }
        assert!(cargo.status().unwrap().success(), "{project} did not build");
        built.insert(project.into());
    }
    let core = target
        .join("wasm32-unknown-unknown/release")
        .join(format!("{}.wasm", name.replace('-', "_")));
    let encoder = wit_component::ComponentEncoder::default()
        .module(&std::fs::read(core).unwrap())
        .unwrap();
    encoder.validate(true).encode().unwrap()
}

const CAMERAS: &str = "../../../examples/cameras";
const OTHER_MAKER: &str = "../../../examples/cameras/other-maker";
const ODD: &str = "tests/odd-part";
const ASKING: &str = "tests/asking-part";
const SIGNER: &str = "did:key:zTheMaker";

/// The engine of the closed process, here beside the test.
struct Beside;

impl Boxes for Beside {
    fn run(
        &self,
        program: &[u8],
        work: Work,
        home: &mut dyn FnMut(Ask) -> Option<Answer>,
    ) -> Result<Done, String> {
        let program = Program::new(program)?;
        // The program runs on a thread of its own, and Home answers on this one.
        let (ask, asked) = std::sync::mpsc::channel::<(Ask, std::sync::mpsc::Sender<Answer>)>();
        let running = std::thread::spawn(move || {
            let wants = move |wish: Ask| {
                let (give, given) = std::sync::mpsc::channel();
                ask.send((wish, give)).ok()?;
                given.recv().ok()
            };
            program.run(work, Box::new(wants))
        });
        for (wish, give) in asked {
            if let Some(answer) = home(wish) {
                let _ = give.send(answer);
            }
        }
        running.join().unwrap()
    }
}

struct Test {
    folder: tempfile::TempDir,
    home: Arc<Abilities>,
}

fn open(folder: &Path, far: Box<dyn Far>) -> Arc<Abilities> {
    let (on, trust) = (Box::new(|| Ok(())), Box::new(|_: &str, _: &str| Ok(())));
    Arc::new(Abilities::open(folder, on, trust, far, Box::new(Beside)).unwrap())
}

impl Test {
    fn new() -> Self {
        Self::with(Box::new(NoWay))
    }

    fn with(far: Box<dyn Far>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = open(folder.path(), far);
        Self { folder, home }
    }

    fn add(&self, id: &str, project: &str, name: &str, folder: Option<PathBuf>) -> String {
        self.home
            .add(id, &program(project, name), SIGNER, folder)
            .unwrap()
            .name
    }

    fn allow(&self, who: &str, part: &str) -> String {
        self.home
            .allow(&who.parse().unwrap(), part, None, None, None)
            .unwrap()[0]
            .handle
            .clone()
    }

    /// The owner opens the app and reads what is on the wall.
    fn wall(&self) -> String {
        let given = self
            .home
            .try_it("Camera wall", "camera-wall", "show", &Map::new())
            .unwrap();
        assert!(matches!(&given[0].value, Value::Picture(bytes) if bytes.starts_with(b"\x89PNG")));
        text(&given[1])
    }

    fn odd(&self, action: &str, input: &str) -> Result<String, String> {
        let input = match input {
            "" => Map::new(),
            text => Map::from_iter([("text".to_string(), json!(text))]),
        };
        self.home
            .try_it("Odd part", "odd", action, &input)
            .map(|given| text(&given[0]))
    }
}

fn text(entry: &Entry) -> String {
    match &entry.value {
        Value::Text(text) => text.clone(),
        Value::Whole(number) => number.to_string(),
        other => format!("{other:?}"),
    }
}

/// Two small pictures in a folder, as a camera program would leave them.
fn pictures() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    put_pictures(folder.path());
    folder
}

fn put_pictures(folder: &Path) {
    // One grey dot. The app and Home read it as they read any other file.
    let dot = hex::decode(concat!(
        "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b550000",
        "000d494441547801010200fdff008000820081c36e25e00000000049454e44ae426082"
    ));
    std::fs::write(folder.join("garden.png"), dot.unwrap()).unwrap();
    std::fs::write(folder.join("notes.txt"), "not a picture").unwrap();
}

/// Another Home in the same test. The identity comes from the connection.
struct Wire {
    there: Arc<Abilities>,
    as_home: String,
}

impl Far for Wire {
    fn ask(&self, home: &str, _: Option<&str>, question: &Json) -> Result<Json, String> {
        assert_eq!(home, "did:key:zThere");
        Ok(self.there.answer_home(&self.as_home, question))
    }
}

#[test]
fn an_app_uses_a_camera_that_somebody_else_made_later() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.allow("home:did:key:zHere", "Drawn camera");

    let wire = Wire {
        there: there.home.clone(),
        as_home: "did:key:zHere".into(),
    };
    let here = Test::with(Box::new(wire));
    let folder = pictures();
    here.add("wallapp", CAMERAS, "wall", None);
    here.add("drawnhere", CAMERAS, "drawn", None);
    here.add("shelfhere", CAMERAS, "shelf", Some(folder.path().into()));
    let far = here
        .home
        .connect("did:key:zThere", "Summer house", None)
        .unwrap();
    assert_eq!(far[0].name, "Camera 1 at Summer house");
    let app = fingerprint(&program(CAMERAS, "wall"));

    // The app starts with nothing, and the owner sees what it would like.
    assert!(here.wall().starts_with("There is no camera"));
    let could = here.home.view().unwrap()["could_use"].clone();
    assert_eq!(could.as_array().unwrap().len(), 3, "{could}");
    assert_eq!(could[0]["name"], "Camera wall");

    for part in ["Drawn camera", "Folder camera", "Camera 1 at Summer house"] {
        here.allow("app:wallapp", part);
    }
    assert_eq!(
        here.wall(),
        "1: Camera 1, a picture; 2: Camera 2, a picture; 3: Camera 3, a picture"
    );

    // A fourth one, by another maker, long after the app was built.
    here.add("warmhere", OTHER_MAKER, "warm-camera", None);
    assert!(
        !here.wall().contains("Camera 4"),
        "nothing is allowed by itself"
    );
    let could = here.home.view().unwrap()["could_use"].clone();
    assert_eq!(
        (&could[0]["part_name"], &could[0]["title"]),
        (&json!("Warmth camera"), &json!("Camera"))
    );
    here.home
        .allow(
            &"app:wallapp".parse().unwrap(),
            "Warmth camera",
            Some("camera"),
            None,
            None,
        )
        .unwrap();
    assert!(here.wall().ends_with("4: Camera 4, a picture"));
    assert_eq!(fingerprint(&program(CAMERAS, "wall")), app);

    // The app sees four cameras and nothing about any of them.
    let wall: Who = "app:wallapp".parse().unwrap();
    let known = here.home.known(&wall).unwrap();
    assert_eq!(known.len(), 1);
    let published = include_str!("../../../../examples/cameras/camera-1.json");
    let published: Ability = serde_json::from_str(published).unwrap();
    assert_eq!(known[0].fingerprint(), published.fingerprint());
    let found = here.home.find(&wall, published).unwrap();
    let labels: Vec<_> = found.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(labels, ["Camera 1", "Camera 2", "Camera 3", "Camera 4"]);

    // The owner sees where each one comes from.
    let book = here.home.book().unwrap();
    let origin = |name: &str| book.named(name).unwrap().origin(&book);
    assert_eq!(origin("Drawn camera").comes, Comes::MadeUp);
    assert_eq!(origin("Folder camera").comes, Comes::ThisComputer);
    assert_eq!(origin("Camera 1 at Summer house").comes, Comes::OtherHome);
    assert_eq!(origin("Warmth camera").comes, Comes::MadeUp);
    let told = origin("Camera wall").home_knows;
    assert!(
        told.contains("Folder camera (from this computer)"),
        "{told}"
    );
    let told = origin("Camera 1 at Summer house").home_knows;
    assert!(
        told.ends_with("Summer house. That Home says: made by a program."),
        "{told}"
    );

    // Both Homes kept a record of the use of the far camera.
    let there_says = there.home.view().unwrap()["latest"][0]["says"].to_string();
    assert!(
        there_says.contains("another Home (zHere) used Drawn camera"),
        "{there_says}"
    );
    assert_eq!(here.home.check_record().unwrap().1, Vec::<String>::new());
}

#[test]
fn a_part_that_asks_home_without_end_does_not_hold_the_owner() {
    let test = Test::new();
    let folder = pictures();
    test.add("odd", ODD, "odd-part", Some(folder.path().into()));
    let home = test.home.clone();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let input = Map::new();
        let answer = home.try_it("Odd part", "odd", "clock", &input);
        let _ = done.send(answer);
    });
    let ended = waited.recv_timeout(std::time::Duration::from_secs(20));
    let answer = ended.expect("the part held the owner");
    let why = answer.unwrap_err();
    assert!(why.contains("it asked Home too many things"), "{why}");
}

#[test]
fn a_part_that_asks_too_often_while_it_describes_itself_is_refused() {
    let test = Test::new();
    let refusal = test
        .home
        .add("asking", &program(ASKING, "asking-part"), SIGNER, None)
        .unwrap_err();
    assert!(
        refusal.contains("it asked Home too many things"),
        "{refusal}"
    );
}

#[test]
fn a_broken_camera_leaves_the_others_and_the_app_as_they_are() {
    let test = Test::new();
    test.add("wallapp", CAMERAS, "wall", None);
    test.add("stuckhere", CAMERAS, "stuck", None);
    test.add("drawnhere", CAMERAS, "drawn", None);
    test.allow("app:wallapp", "Broken camera");
    test.allow("app:wallapp", "Drawn camera");
    assert_eq!(
        test.wall(),
        "1: Camera 1, no picture; 2: Camera 2, a picture"
    );
    let latest = test.home.latest(10).unwrap();
    let ended = |part: &str| {
        let mut own = latest
            .iter()
            .filter(|line| line.what == What::Ended && line.note.part == part);
        own.next().unwrap().note.outcome.clone().unwrap()
    };
    assert_eq!(ended("stuckhere"), "it did not come to an end");
    assert_eq!(ended("drawnhere"), "answered");
    assert_eq!(ended("wallapp"), "answered");
    assert_eq!(
        test.wall(),
        "1: Camera 1, no picture; 2: Camera 2, a picture"
    );
}

#[test]
fn a_folder_that_cannot_be_read_is_not_taken_for_an_empty_one() {
    let test = Test::new();
    let folder = pictures();
    test.add("odd", ODD, "odd-part", Some(folder.path().into()));
    for n in 0..=100_000 {
        std::fs::write(folder.path().join(format!("n{n}")), b"").unwrap();
    }
    let refusal = test.odd("files", "notes.txt").unwrap_err();
    assert!(refusal.contains("cannot be read"), "{refusal}");
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_swapped_for_a_link_is_not_read() {
    let test = Test::new();
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("pictures");
    std::fs::create_dir(&folder).unwrap();
    put_pictures(&folder);
    test.add("odd", ODD, "odd-part", Some(folder.clone()));
    std::fs::rename(&folder, root.path().join("kept-folder")).unwrap();
    let other = pictures();
    std::fs::write(other.path().join("notes.txt"), "from the other folder").unwrap();
    std::os::unix::fs::symlink(other.path(), &folder).unwrap();
    let refusal = test.odd("files", "notes.txt").unwrap_err();
    assert!(
        refusal.contains("not there") || refusal.contains("cannot be read"),
        "{refusal}"
    );
}

#[test]
fn what_a_part_does_wrong_ends_that_one_call() {
    let test = Test::new();
    let folder = pictures();
    std::fs::write(
        folder
            .path()
            .parent()
            .unwrap()
            .join("elastos-abilities-outside"),
        "outside",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hosts", folder.path().join("link.txt")).unwrap();
    // A part that sees an open door while it describes itself would say so.
    assert_eq!(
        test.add("odd", ODD, "odd-part", Some(folder.path().into())),
        "Odd part"
    );
    for (action, why) in [
        (
            "lie",
            "its answer is not what it promised: result does not fit",
        ),
        (
            "add",
            "its answer is not what it promised: there are more values",
        ),
        ("stop", "it stopped by a fault"),
        ("grab", "it stopped by a fault"),
        ("sink", "it stopped by a fault"),
        ("scold", "the part says: line oneline two"),
    ] {
        let refusal = test.odd(action, "").unwrap_err();
        assert!(refusal.contains(why), "{action}: {refusal}");
        // It starts fresh each time and remembers nothing.
        assert_eq!(test.odd("count", "").unwrap(), "0");
    }
    // Its one folder, and no way out of it.
    assert_eq!(
        test.odd("files", "notes.txt").unwrap(),
        "garden.png,notes.txt | not a picture"
    );
    for name in [
        "../elastos-abilities-outside",
        "/etc/hosts",
        "link.txt",
        ".",
        "",
        "a/b",
        ".hidden",
    ] {
        assert_eq!(
            test.odd("files", name).unwrap(),
            "garden.png,notes.txt | nothing",
            "{name}"
        );
    }
    let _ = std::fs::remove_file(
        folder
            .path()
            .parent()
            .unwrap()
            .join("elastos-abilities-outside"),
    );
}

#[test]
fn nothing_is_used_that_the_owner_has_not_allowed() {
    let test = Test::new();
    let folder = pictures();
    test.add("odd", ODD, "odd-part", Some(folder.path().into()));
    test.add("drawnhere", CAMERAS, "drawn", None);
    let (one, two): (Who, Who) = ("agent:one".parse().unwrap(), "agent:two".parse().unwrap());
    let refused = |who: &Who, handle: &str, action: &str| {
        test.home.use_it(who, handle, action, vec![]).unwrap_err()
    };

    assert_eq!(
        refused(&one, "h00000000000000000000", "count"),
        Trouble::NotAllowed
    );
    let handle = test.allow("agent:one", "Odd part");
    assert!(test.home.use_it(&one, &handle, "count", vec![]).is_ok());
    // The handle of one program is worth nothing to another one.
    assert_eq!(refused(&two, &handle, "count"), Trouble::NotAllowed);
    assert_ne!(test.allow("agent:two", "Odd part"), handle);
    // What changes something has to be named, and naming one does not name all.
    assert_eq!(refused(&one, &handle, "change"), Trouble::NotAllowed);
    assert_eq!(refused(&one, &handle, "nonsense"), Trouble::Unknown);
    let named = ["change".to_string()];
    test.home
        .allow(&one, "Odd part", Some("odd"), Some(&named), None)
        .unwrap();
    assert!(test.home.use_it(&one, &handle, "change", vec![]).is_ok());
    assert_eq!(refused(&one, &handle, "count"), Trouble::NotAllowed);
    // Input that does not fit never reaches the part.
    let wrong = vec![Entry {
        name: "text".into(),
        value: Value::Whole(1),
    }];
    assert_eq!(
        test.home
            .use_it(&one, &handle, "change", wrong)
            .unwrap_err(),
        Trouble::WrongInput
    );
    // An app that uses no other parts gets no permission for one.
    let refusal = test
        .home
        .allow(
            &"app:drawnhere".parse().unwrap(),
            "Odd part",
            None,
            None,
            None,
        )
        .unwrap_err();
    assert!(refusal.contains("uses no other parts"), "{refusal}");
    test.home
        .allow(&"app:odd".parse().unwrap(), "Odd part", None, None, None)
        .unwrap_err();

    // A program that guesses is told no, whatever it guesses.
    assert_eq!(test.odd("ask", &handle).unwrap(), "not-allowed");
    assert_eq!(test.odd("reach", "").unwrap(), "0 known, 0 found");

    assert_eq!(test.home.take_back(&one, "Odd part").unwrap(), 1);
    assert_eq!(refused(&one, &handle, "change"), Trouble::NotAllowed);
    assert!(test.home.known(&one).unwrap().is_empty());
    // Every no is in the record.
    let latest = test.home.latest(100).unwrap();
    assert_eq!(
        latest
            .iter()
            .filter(|line| line.what == What::Refused)
            .count(),
        8
    );
}

/// A far Home whose answer comes only after the owner changed something here.
struct Slow {
    here: Arc<OnceLock<Weak<Abilities>>>,
    there: Arc<Abilities>,
}

impl Far for Slow {
    fn ask(&self, _: &str, _: Option<&str>, question: &Json) -> Result<Json, String> {
        let answer = self.there.answer_home("did:key:zHere", question);
        if question["op"] == "act" {
            let here = self.here.get().unwrap().upgrade().unwrap();
            here.take_back(&"agent:one".parse().unwrap(), "Camera 1 at Shed")
                .unwrap();
        }
        Ok(answer)
    }
}

#[test]
fn a_permission_that_is_taken_back_during_a_use_ends_it() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.allow("home:did:key:zHere", "Drawn camera");
    let later = Arc::new(OnceLock::new());
    let here = Test::with(Box::new(Slow {
        here: later.clone(),
        there: there.home.clone(),
    }));
    later.set(Arc::downgrade(&here.home)).unwrap();
    here.home.connect("did:key:zThere", "Shed", None).unwrap();
    let handle = here.allow("agent:one", "Camera 1 at Shed");
    let used = here.home.use_it(
        &"agent:one".parse().unwrap(),
        &handle,
        "take-picture",
        vec![],
    );
    assert_eq!(used.unwrap_err(), Trouble::NotAllowed);
    let outcome = here.home.latest(1).unwrap()[0]
        .note
        .outcome
        .clone()
        .unwrap();
    assert_eq!(
        outcome,
        "the owner took the permission back while it worked"
    );
}

#[test]
fn another_home_gets_only_what_was_allowed_to_it() {
    let there = Test::new();
    let folder = pictures();
    there.add("shelfthere", CAMERAS, "shelf", Some(folder.path().into()));
    there.add("drawnthere", CAMERAS, "drawn", None);
    let ask = |home: &str, question: Json| there.home.answer_home(home, &question);
    let describe = || json!({"op": "describe"});
    assert_eq!(ask("did:key:zHere", describe()), json!({"offers": []}));

    let handle = there.allow("home:did:key:zHere", "Folder camera");
    let offers = ask("did:key:zHere", describe());
    assert_eq!(offers["offers"].as_array().unwrap().len(), 1);
    assert_eq!(offers["offers"][0]["comes"], "this-computer");
    // It learns where the pictures come from, not the folder, the name or the id.
    for private in [
        folder.path().to_str().unwrap(),
        "Folder camera",
        "shelfthere",
        SIGNER,
    ] {
        assert!(!offers.to_string().contains(private), "{offers}");
    }
    let act = |handle: &str| json!({"op": "act", "handle": handle, "action": "take-picture", "input": {}});
    assert!(ask("did:key:zHere", act(&handle))["gives"]["picture"].is_string());
    let no = json!({"trouble": "not-allowed"});
    assert_eq!(ask("did:key:zOther", act(&handle)), no);
    assert_eq!(ask("no identity", act(&handle)), no);
    let (short, whole) = ("home:zHere".parse::<Who>(), "home:did:key:zHere".parse());
    assert_eq!(short.unwrap(), whole.unwrap());
    assert_eq!(ask("did:key:zOther", describe()), json!({"offers": []}));
    let wrong = json!({"op": "act", "handle": handle, "action": "take-picture", "input": {"x": 1}});
    assert_eq!(
        ask("did:key:zHere", wrong),
        json!({"trouble": "wrong-input"})
    );
    assert_eq!(
        ask("did:key:zHere", json!({"op": "add"})),
        json!({"trouble": "unknown"})
    );
    there
        .home
        .take_back(&"home:did:key:zHere".parse().unwrap(), "Folder camera")
        .unwrap();
    assert_eq!(ask("did:key:zHere", act(&handle)), no);
}

/// Notes where this Home looks for the other one.
struct Looked {
    at: Arc<Mutex<Vec<Option<String>>>>,
    there: Arc<Abilities>,
}

impl Far for Looked {
    fn ask(&self, _: &str, address: Option<&str>, question: &Json) -> Result<Json, String> {
        self.at.lock().unwrap().push(address.map(Into::into));
        Ok(self.there.answer_home("did:key:zHere", question))
    }
}

#[test]
fn the_owner_says_once_where_another_home_is() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.allow("home:did:key:zHere", "Drawn camera");
    let at = Arc::new(Mutex::new(vec![]));
    let here = Test::with(Box::new(Looked {
        at: at.clone(),
        there: there.home.clone(),
    }));
    let connect = |address| here.home.connect("did:key:zThere", "Shed", address);
    let picture = || {
        let given = here
            .home
            .try_it("Camera 1 at Shed", "camera", "take-picture", &Map::new());
        given.unwrap();
        at.lock().unwrap().pop().unwrap()
    };
    assert_eq!(connect(None).unwrap().len(), 1);
    // The identity as a person reads it means the same Home.
    let short = here.home.connect("zThere", "Shed", None);
    assert_eq!(short.unwrap(), vec![]);
    at.lock().unwrap().clear();
    assert_eq!(picture(), None);
    let long = "x".repeat(9000);
    for wrong in ["", "two words", "line\n", &long] {
        connect(Some(wrong)).unwrap_err();
    }
    assert_eq!(picture(), None);
    // A new address is for the parts that are here already, too, and it stays.
    for address in ["shed-1", "shed-2"] {
        assert_eq!(connect(Some(address)).unwrap(), vec![]);
        assert_eq!(picture().unwrap(), address);
        assert_eq!(connect(None).unwrap(), vec![]);
        assert_eq!(at.lock().unwrap().pop().unwrap().unwrap(), address);
        assert_eq!(picture().unwrap(), address);
    }
    let view = here.home.view().unwrap().to_string();
    assert!(!view.contains("shed-2"), "{view}");
}

#[test]
fn a_changed_program_and_a_withdrawn_publisher_are_not_run() {
    let folder = tempfile::tempdir().unwrap();
    let trusted = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let asked = trusted.clone();
    let trust = Box::new(move |_: &str, signer: &str| {
        assert_eq!(signer, SIGNER);
        match asked.load(std::sync::atomic::Ordering::SeqCst) {
            true => Ok(()),
            false => Err("you no longer accept this publisher".to_string()),
        }
    });
    let on = Box::new(|| Ok(()));
    let home = Arc::new(
        Abilities::open(folder.path(), on, trust, Box::new(NoWay), Box::new(Beside)).unwrap(),
    );
    let bytes = program(CAMERAS, "drawn");
    home.add("drawn", &bytes, SIGNER, None).unwrap();
    let picture = || home.try_it("Drawn camera", "camera", "take-picture", &Map::new());
    picture().unwrap();
    trusted.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        picture().unwrap_err(),
        "you no longer accept this publisher"
    );
    home.add("again", &bytes, SIGNER, None).unwrap_err();
    trusted.store(true, std::sync::atomic::Ordering::SeqCst);

    let file = folder
        .path()
        .join("programs")
        .join(format!("{}.wasm", fingerprint(&bytes)));
    std::fs::write(&file, program(CAMERAS, "stuck")).unwrap();
    assert!(picture().unwrap_err().contains("changed on the disk"));
    std::fs::write(&file, &bytes).unwrap();
    picture().unwrap();
    // What the owner had is there for the next program that opens it.
    drop(home);
    let home = open(folder.path(), Box::new(NoWay));
    home.try_it("Drawn camera", "camera", "take-picture", &Map::new())
        .unwrap();
    home.remove("Drawn camera").unwrap();
    assert!(!file.exists());
    // A list that cannot be read is never replaced by an empty one.
    std::fs::write(folder.path().join("book.json"), "{").unwrap();
    home.view().unwrap_err();
    home.add("drawn", &bytes, SIGNER, None).unwrap_err();
    assert_eq!(
        std::fs::read_to_string(folder.path().join("book.json")).unwrap(),
        "{"
    );
}

/// Counts how often this Home really turned to the other one.
struct Counted {
    uses: Arc<std::sync::atomic::AtomicUsize>,
    there: Arc<Abilities>,
}

impl Far for Counted {
    fn ask(&self, _: &str, _: Option<&str>, question: &Json) -> Result<Json, String> {
        if question["op"] == "act" {
            self.uses.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(self.there.answer_home("did:key:zHere", question))
    }
}

#[test]
fn nothing_is_used_that_cannot_be_recorded() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.allow("home:did:key:zHere", "Drawn camera");
    let uses = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let used = || uses.load(std::sync::atomic::Ordering::SeqCst);
    let here = Test::with(Box::new(Counted {
        uses: uses.clone(),
        there: there.home.clone(),
    }));
    here.home.connect("did:key:zThere", "Shed", None).unwrap();
    let handle = here.allow("agent:one", "Camera 1 at Shed");
    let one: Who = "agent:one".parse().unwrap();
    let record = here.folder.path().join("record.jsonl");
    let kept = std::fs::read(&record).unwrap();
    std::fs::remove_file(&record).unwrap();
    std::fs::create_dir(&record).unwrap();
    let picture = || here.home.use_it(&one, &handle, "take-picture", vec![]);
    assert_eq!(picture().unwrap_err(), Trouble::NoAnswer);
    let refusal = here
        .home
        .try_it("Camera 1 at Shed", "camera", "take-picture", &Map::new())
        .unwrap_err();
    assert!(refusal.contains("could not write its record"), "{refusal}");
    assert_eq!(used(), 0, "the part was asked and nothing says so");
    std::fs::remove_dir(&record).unwrap();
    std::fs::write(&record, kept).unwrap();
    picture().unwrap();
    assert_eq!(used(), 1);
    // The two that were refused left nothing behind, and nothing is missing.
    assert_eq!(here.home.check_record().unwrap(), (4, vec![]));
}

/// Another Home that describes its last part wrongly as long as it is told to.
struct Muddled {
    wrong: Arc<AtomicBool>,
    there: Arc<Abilities>,
}

impl Far for Muddled {
    fn ask(&self, _: &str, _: Option<&str>, question: &Json) -> Result<Json, String> {
        let mut answer = self.there.answer_home("did:key:zHere", question);
        if self.wrong.load(SeqCst) {
            let last = answer["offers"].as_array_mut().unwrap().last_mut();
            last.unwrap()["handle"] = json!("not a handle");
        }
        Ok(answer)
    }
}

#[test]
fn what_the_owner_is_told_has_failed_has_changed_nothing() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.add("warmthere", OTHER_MAKER, "warm-camera", None);
    there.allow("home:did:key:zHere", "Drawn camera");
    there.allow("home:did:key:zHere", "Warmth camera");
    let wrong = Arc::new(AtomicBool::new(true));
    let here = Test::with(Box::new(Muddled {
        wrong: wrong.clone(),
        there: there.home.clone(),
    }));
    let home = &here.home;
    here.add("drawn", CAMERAS, "drawn", None);
    here.allow("agent:one", "Drawn camera");
    let before = home.book().unwrap();
    let (one, two): (Who, Who) = ("agent:one".parse().unwrap(), "agent:two".parse().unwrap());
    let warm = program(OTHER_MAKER, "warm-camera");
    let add = || home.add("warm", &warm, SIGNER, None).map(drop);
    let allow = || {
        let given = home.allow(&two, "Drawn camera", None, None, None);
        given.map(drop)
    };
    let connect = || {
        home.connect("did:key:zThere", "Shed", None)
            .map(|new| new.len())
    };

    // One wrong description among several: none of them comes in.
    let refusal = connect().unwrap_err();
    assert!(refusal.contains("its handle"), "{refusal}");
    assert_eq!(home.book().unwrap(), before);
    wrong.store(false, SeqCst);

    let record = here.folder.path().join("record.jsonl");
    let kept = std::fs::read(&record).unwrap();
    std::fs::remove_file(&record).unwrap();
    std::fs::create_dir(&record).unwrap();
    for (what, answer) in [
        ("add", add()),
        ("allow", allow()),
        ("take back", home.take_back(&one, "Drawn camera").map(drop)),
        ("connect", connect().map(drop)),
        ("remove", home.remove("Drawn camera").map(drop)),
    ] {
        let refusal = answer.unwrap_err();
        assert!(refusal.contains("could not write its record"), "{refusal}");
        assert_eq!(home.book().unwrap(), before, "{what}");
    }
    std::fs::remove_dir(&record).unwrap();
    std::fs::write(&record, kept).unwrap();

    // The same again, now that it can be recorded.
    let picture = home.try_it("Drawn camera", "camera", "take-picture", &Map::new());
    picture.unwrap();
    add().unwrap();
    allow().unwrap();
    assert_eq!(home.take_back(&one, "Drawn camera").unwrap(), 1);
    assert_eq!(home.take_back(&one, "Drawn camera").unwrap(), 0);
    assert_eq!(connect().unwrap(), 3);
    home.remove("Drawn camera").unwrap();
    let mut told: Vec<_> = home.latest(100).unwrap();
    told.reverse();
    let told: Vec<_> = told.iter().map(|line| line.what).collect();
    use What::*;
    assert_eq!(
        told,
        [Added, Allowed, Began, Ended, Added, Allowed, TakenBack, Added, Added, Added, Removed]
    );
    assert_eq!(home.check_record().unwrap(), (11, vec![]));
}

/// The owner turns parts off while another Home still works.
struct TurnedOff {
    on: Arc<AtomicBool>,
    there: Arc<Abilities>,
}

impl Far for TurnedOff {
    fn ask(&self, _: &str, _: Option<&str>, question: &Json) -> Result<Json, String> {
        if question["op"] == "act" {
            self.on.store(false, SeqCst);
        }
        Ok(self.there.answer_home("did:key:zHere", question))
    }
}

#[test]
fn parts_that_are_turned_off_stop_for_what_is_already_open() {
    let there = Test::new();
    there.add("drawnthere", CAMERAS, "drawn", None);
    there.allow("home:did:key:zHere", "Drawn camera");
    let folder = tempfile::tempdir().unwrap();
    let on = Arc::new(AtomicBool::new(true));
    let far = TurnedOff {
        on: on.clone(),
        there: there.home.clone(),
    };
    let asked = on.clone();
    let switch = Box::new(move || match asked.load(SeqCst) {
        true => Ok(()),
        false => Err("parts are off".to_string()),
    });
    let trust = Box::new(|_: &str, _: &str| Ok(()));
    let home = Abilities::open(
        folder.path(),
        switch,
        trust,
        Box::new(far),
        Box::new(Beside),
    )
    .unwrap();
    let home = Arc::new(home);
    home.add("drawn", &program(CAMERAS, "drawn"), SIGNER, None)
        .unwrap();
    home.connect("did:key:zThere", "Shed", None).unwrap();
    let one: Who = "agent:one".parse().unwrap();
    let given = home.allow(&one, "Drawn camera", None, None, None).unwrap();
    let handle = given[0].handle.as_str();
    let tools = Tools::new(home.clone(), "one").unwrap();
    let ask = |method: &str| -> Json {
        let params = json!({"name": "camera_take-picture", "arguments": {}});
        let line = json!({"id": 1, "method": method, "params": params}).to_string();
        serde_json::from_str(&tools.answer(&line).unwrap()).unwrap()
    };
    let owner = |part: &str| {
        let request = json!({"part": part, "ability": "camera", "action": "take-picture"});
        home.answer_owner("try", &request)
    };
    owner("Drawn camera").unwrap();
    assert_eq!(ask("tools/call")["result"]["isError"], false);

    // What was being asked at that moment is given to nobody.
    assert_eq!(owner("Camera 1 at Shed").unwrap_err(), "parts are off");
    let ended = home.latest(1).unwrap()[0].note.outcome.clone();
    assert_eq!(ended.unwrap(), "parts are off");
    let before = home.check_record().unwrap();

    assert_eq!(owner("Drawn camera").unwrap_err(), "parts are off");
    let view = home.answer_owner("view", &Json::Null);
    assert_eq!(view.unwrap_err(), "parts are off");
    home.remove("Drawn camera").unwrap_err();
    assert_eq!(
        home.use_it(&one, handle, "take-picture", vec![])
            .unwrap_err(),
        Trouble::NoAnswer
    );
    assert_eq!(ask("tools/list")["error"]["code"], -32603);
    let call = &ask("tools/call")["result"];
    assert_eq!(call["isError"], true);
    assert_eq!(call["content"][0]["text"], "This Home gives no tools now.");
    assert_eq!(
        home.answer_home("did:key:zThere", &json!({"op": "describe"})),
        json!({"trouble": "no-answer"})
    );
    assert_eq!(home.check_record().unwrap(), before, "a part was asked");

    // Nothing was deleted.
    on.store(true, SeqCst);
    assert_eq!(home.book().unwrap().parts.len(), 2);
    assert_eq!(ask("tools/call")["result"]["isError"], false);
}

#[test]
fn programs_that_ask_each_other_come_to_an_end() {
    let test = Test::new();
    let folder = pictures();
    let bytes = program(ODD, "odd-part");
    for id in ["one", "two", "three", "four", "five", "six"] {
        test.home
            .add(id, &bytes, SIGNER, Some(folder.path().into()))
            .unwrap();
    }
    for (id, next) in [
        ("one", "two"),
        ("two", "three"),
        ("three", "four"),
        ("four", "five"),
        ("five", "six"),
        ("six", "one"),
    ] {
        test.allow(&format!("app:{id}"), next);
    }
    let given = test
        .home
        .try_it("one", "odd", "relay", &Map::new())
        .unwrap();
    assert_eq!(text(&given[0]), "111");
    let circle = Test::new();
    circle
        .home
        .add("one", &bytes, SIGNER, Some(folder.path().into()))
        .unwrap();
    circle
        .home
        .add("two", &bytes, SIGNER, Some(folder.path().into()))
        .unwrap();
    circle.allow("app:one", "two");
    circle.allow("app:two", "one");
    let given = circle
        .home
        .try_it("one", "odd", "relay", &Map::new())
        .unwrap();
    assert_eq!(text(&given[0]), "1");
}

#[test]
fn a_helper_that_knows_nothing_finds_and_uses_what_is_there() {
    let test = Test::new();
    let tools = Tools::new(test.home.clone(), "helper").unwrap();
    let ask = |method: &str, params: Json| -> Json {
        let line =
            json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string();
        let answer: Json = serde_json::from_str(&tools.answer(&line).unwrap()).unwrap();
        assert_eq!(answer["id"], 7);
        answer["result"].clone()
    };
    assert_eq!(
        ask("initialize", json!({}))["protocolVersion"],
        "2025-06-18"
    );
    assert_eq!(ask("tools/list", json!({})), json!({"tools": []}));
    test.add("warm", OTHER_MAKER, "warm-camera", None);
    test.add("drawn", CAMERAS, "drawn", None);
    assert_eq!(
        ask("tools/list", json!({})),
        json!({"tools": []}),
        "the owner has allowed nothing"
    );
    test.allow("agent:helper", "Warmth camera");
    test.allow("agent:helper", "Drawn camera");

    // It asks for a temperature and has never heard of a thermometer.
    let list = ask("tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(list.len(), 2);
    let tool = list
        .iter()
        .find(|tool| {
            tool["description"]
                .as_str()
                .unwrap()
                .contains("temperature")
        })
        .unwrap();
    let mut input = Map::new();
    for name in tool["inputSchema"]["required"].as_array().unwrap() {
        let name = name.as_str().unwrap();
        input.insert(
            name.into(),
            tool["inputSchema"]["properties"][name]["enum"][0].clone(),
        );
    }
    let answer = ask(
        "tools/call",
        json!({"name": tool["name"], "arguments": input}),
    );
    assert_eq!(answer["isError"], false, "{answer}");
    assert!(
        answer["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("temperature: "),
        "{answer}"
    );

    // Two parts can take a picture, so it has to say which.
    let tool = list
        .iter()
        .find(|tool| tool["description"].as_str().unwrap().contains("picture"))
        .unwrap();
    let which = tool["inputSchema"]["properties"]["which"]["enum"]
        .as_array()
        .unwrap();
    assert_eq!(which.len(), 2);
    let answer = ask("tools/call", json!({"name": tool["name"], "arguments": {}}));
    assert_eq!(answer["isError"], true);
    let answer = ask(
        "tools/call",
        json!({"name": tool["name"], "arguments": {"which": which[1]}}),
    );
    assert_eq!(answer["content"][0]["mimeType"], "image/png");
    let says = &test.home.view().unwrap()["latest"][0]["says"];
    assert!(
        says.as_str()
            .unwrap()
            .starts_with("helper (AI helper) used Drawn camera: take-picture."),
        "{says}"
    );

    test.home
        .take_back(&"agent:helper".parse().unwrap(), "Drawn camera")
        .unwrap();
    let answer = ask(
        "tools/call",
        json!({"name": tool["name"], "arguments": {"which": which[1]}}),
    );
    assert_eq!(
        answer["content"][0]["text"],
        "The owner of this Home has not allowed this."
    );
    // A notice wants no answer, and nonsense gets a proper no.
    assert_eq!(
        tools.answer(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
        None
    );
    assert!(tools.answer("{").unwrap().contains("-32700"));
    assert!(tools
        .answer(r#"{"id":1,"method":"resources/list"}"#)
        .unwrap()
        .contains("-32601"));
}

#[test]
fn a_program_that_asks_for_anything_else_is_not_taken_in() {
    let test = Test::new();
    let refuse = |text: &str, why: &str| {
        let refusal = test
            .home
            .add("x", &wat::parse_str(text).unwrap(), SIGNER, None)
            .unwrap_err();
        assert!(refusal.contains(why), "{refusal}");
    };
    refuse(
        r#"(component (import "elastos:bus/providers@2.0.0" (instance)))"#,
        "which no part gets",
    );
    refuse(
        r#"(component (import "wasi:sockets/tcp@0.2.0" (instance)))"#,
        "which no part gets",
    );
    refuse("(component)", "it could not run");
    refuse("(module)", "no program that Home can run");
    let refusal = test
        .home
        .add("x", &program(CAMERAS, "shelf"), SIGNER, None)
        .unwrap_err();
    assert!(refusal.contains("Choose the one folder"), "{refusal}");
    let folder = pictures();
    let refusal = test
        .home
        .add(
            "x",
            &program(CAMERAS, "drawn"),
            SIGNER,
            Some(folder.path().into()),
        )
        .unwrap_err();
    assert!(refusal.contains("reads no folder"), "{refusal}");
    test.home
        .add("../x", &program(CAMERAS, "drawn"), SIGNER, None)
        .unwrap_err();
    assert!(test.home.book().unwrap().parts.is_empty());
    assert!(test
        .folder
        .path()
        .join("programs")
        .read_dir()
        .unwrap()
        .next()
        .is_none());
}
