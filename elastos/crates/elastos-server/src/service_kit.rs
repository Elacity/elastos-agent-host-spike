//! `elastos service init` and `build`: a service for the Homes of other people.
//!
//! A project has its operations in `service.json`, in the words of its maker.
//! Building it makes the bundle: the whole manifest with Home's own rules for
//! the box, and the program in the folder of the computer it was built for. A
//! maker with several kinds of computers builds on each, and `--add` puts their
//! programs into one bundle.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{ensure, Context, Result};
use elastos_common::outside_service as names;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::outside_services::{full_name, made_for, rights, Service, PROGRAMS};
use crate::publisher_key;
use crate::signed_form::{descriptor, Method, Methods};
use elastos_runtime::capability::Action;

const PROJECT: &str = "service.json";

/// What a maker writes about their service.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    name: String,
    version: String,
    description: String,
    /// Why somebody wants it, in one sentence. The owner reads it before a yes.
    reason: String,
    /// Whether it gets a folder.
    keeps_files: bool,
    /// The operations, each under the one thing it does: `read`, `write`,
    /// `execute` or `delete`.
    operations: BTreeMap<String, Vec<String>>,
    /// What each operation is for, what a question holds and what comes back.
    /// Home shows it to people, tells it to programs, and holds the service to it.
    #[serde(default)]
    says: Methods,
}

impl Project {
    fn read(dir: &Path) -> Result<Self> {
        let path = dir.join(PROJECT);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("This folder has no {PROJECT}: {}", dir.display()))?;
        serde_json::from_str(&text).with_context(|| format!("{} is not right", path.display()))
    }

    fn manifest(&self, publisher_did: &str, entrypoint: &str) -> Result<serde_json::Value> {
        let resource = format!("localhost://{}/*", full_name(publisher_did, &self.name)?);
        let mut actions = BTreeMap::new();
        for (action, operations) in &self.operations {
            let action = match action.as_str() {
                "read" => Action::Read,
                "write" => Action::Write,
                "delete" => Action::Delete,
                // Home says which other word is wrong when it judges the bundle.
                _ => Action::Execute,
            };
            actions.extend(operations.iter().map(|name| (name.clone(), action)));
        }
        let service = full_name(publisher_did, &self.name)?;
        let named = (&*service, &*self.name, &*self.version);
        let about = Some(&*self.description);
        let says = match self.says.is_empty() {
            true => Vec::new(),
            false => vec![descriptor(named, about, &actions, &self.says)],
        };
        let capabilities: Vec<_> = self
            .operations
            .iter()
            .map(|(action, operations)| {
                json!({"resource": resource, "actions": [action], "operations": operations})
            })
            .collect();
        let mut manifest = json!({
            "schema": "elastos.capsule/v1",
            "name": self.name,
            "version": self.version,
            "description": self.description,
            "role": "provider",
            "type": "native-provider",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "entrypoint": entrypoint,
            "provides": resource,
            "authority": {
                "reason": self.reason,
                "capabilities": capabilities,
                "audit_events": [format!("{}.asked", self.name)],
                "rights": rights(self.keeps_files),
            },
        });
        if !says.is_empty() {
            manifest["interfaces"] = json!(says);
        }
        Ok(manifest)
    }
}

/// What the starter's two operations take and give.
fn starter_says() -> Methods {
    let object = |fields: serde_json::Value, needed: &[&str]| json!({"type": "object", "properties": fields, "required": needed});
    let text = json!({"type": "string", "description": say!("server.the_note")});
    let recall = Method {
        about: say!("server.gives_the_note_back").into(),
        takes: object(json!({}), &[]),
        gives: object(json!({"text": text}), &["text"]),
    };
    let remember = Method {
        about: say!("server.keeps_this_text_as_the_note").into(),
        takes: object(json!({"text": text}), &["text"]),
        gives: object(json!({"remembered": {"type": "boolean"}}), &["remembered"]),
    };
    Methods::from([("recall".into(), recall), ("remember".into(), remember)])
}

/// Makes the project of a small service that works.
pub fn init(parent: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        names::is_word(name),
        say!("server.a_services_name_starts_with_a_small_letter"),
        word_max = names::WORD_MAX
    );
    let dir = parent.join(name);
    fs::create_dir(&dir).with_context(|| format!("Home cannot make {}", dir.display()))?;
    fs::create_dir(dir.join("src"))?;
    let project = Project {
        name: name.into(),
        version: "0.1.0".into(),
        description: say!("server.keeps_one_note_for_the_apps_that_you_allow").into(),
        reason: say!("server.your_apps_can_share_one_note").into(),
        keeps_files: true,
        operations: BTreeMap::from([
            ("read".into(), vec!["recall".into()]),
            ("write".into(), vec!["remember".into()]),
        ]),
        says: starter_says(),
    };
    let mut text = serde_json::to_string_pretty(&project)?;
    text.push('\n');
    fs::write(dir.join(PROJECT), text)?;
    let package = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n\n\
         [profile.release]\nopt-level = \"s\"\nlto = true\npanic = \"abort\"\nstrip = true\n\n\
         # A project of its own, wherever this folder is.\n[workspace]\n"
    );
    fs::write(dir.join("Cargo.toml"), package)?;
    fs::write(dir.join(".gitignore"), "/target\n/dist\n")?;
    fs::write(
        dir.join("src/main.rs"),
        include_str!("service_kit/main.rs.in"),
    )?;
    fs::write(
        dir.join("src/home.rs"),
        include_str!("service_kit/home.rs.in"),
    )?;
    Ok(dir)
}

/// What a build made.
#[derive(Debug)]
pub struct Built {
    pub folder: PathBuf,
    /// How an app asks for it.
    pub name: String,
    pub computers: Vec<String>,
}

/// Compiles the project for this computer and makes a new bundle in `out`, or in
/// a folder of the project that has the version's name.
pub fn build(project_dir: &Path, out: Option<&Path>, add: &[PathBuf]) -> Result<Built> {
    let project = Project::read(project_dir)?;
    let own = project_dir.join("dist").join(&project.version);
    let out = out.unwrap_or(&own);
    // The folder of this person does not go into the program.
    let home = std::env::var("HOME").unwrap_or_default();
    let mut cargo = Command::new("cargo");
    if !home.is_empty() {
        let flag = format!("--remap-path-prefix={home}=/home");
        cargo.env("CARGO_ENCODED_RUSTFLAGS", flag);
    }
    let built = cargo
        .args([
            "build",
            "--release",
            "--message-format",
            "json-render-diagnostics",
        ])
        .arg("--target-dir")
        .arg("target")
        .current_dir(project_dir)
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("Home cannot start cargo. Install Rust first: https://rustup.rs")?;
    ensure!(
        built.status.success(),
        say!("server.the_service_was_not_built")
    );
    let program = executable(&built.stdout)
        .context(say!("server.the_project_makes_no_program_or_more_than_one"))?;
    assemble(&project, &fs::read(program)?, out, add)
}

/// The one program among the messages of cargo.
fn executable(messages: &[u8]) -> Option<PathBuf> {
    let lines = messages.split(|byte| *byte == b'\n');
    let messages = lines.filter_map(|it| serde_json::from_slice::<serde_json::Value>(it).ok());
    let mut programs = messages.filter_map(|it| it["executable"].as_str().map(PathBuf::from));
    let program = programs.next()?;
    programs.next().is_none().then_some(program)
}

fn assemble(project: &Project, program: &[u8], out: &Path, add: &[PathBuf]) -> Result<Built> {
    ensure!(
        !out.try_exists()?,
        say!("server.out_is_there_already_choose_a_new_folder_with"),
        out = out.display()
    );
    let home = publisher_key::publisher_key_data_dir()?;
    let key = publisher_key::open_publisher_key(&home)?;
    let here = crate::setup::detect_platform();
    let own = std::env::var("HOME").unwrap_or_default();
    ensure!(
        own.is_empty() || !holds(program, format!("{own}/").as_bytes()),
        say!("server.the_program_has_the_path_of_your_folder_in_it")
    );
    ensure!(
        made_for(program) == Some(here.as_str()),
        say!("server.the_program_was_not_made_for_this_computer")
    );
    let mut programs = BTreeMap::from([(here, program.to_vec())]);
    for other in add {
        for (computer, program) in programs_of(other, project, key.did())? {
            programs.entry(computer).or_insert(program);
        }
    }
    let computers: Vec<_> = programs.keys().cloned().collect();
    let entrypoint = format!("{PROGRAMS}{}/{}", computers[0], project.name);
    let parent = out.parent().filter(|it| !it.as_os_str().is_empty());
    let parent = parent.unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let whole = tempfile::Builder::new()
        .prefix(".service-")
        .tempdir_in(parent)?;
    let folder = whole.path().join("bundle");
    fs::create_dir(&folder)?;
    let manifest = project.manifest(key.did(), &entrypoint)?;
    let mut text = serde_json::to_string_pretty(&manifest)?;
    text.push('\n');
    fs::write(folder.join("capsule.json"), text)?;
    for (computer, program) in &programs {
        let place = folder.join(PROGRAMS).join(computer);
        fs::create_dir_all(&place)?;
        let file = place.join(&project.name);
        fs::write(&file, program)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        }
    }
    // Home's own question, so nobody publishes what a Home then refuses.
    let service = judged(&folder, key.did())?;
    ensure!(
        !service.methods.is_empty(),
        say!("server.say_in_service_json_under_says_what_each")
    );
    fs::rename(&folder, out)?;
    Ok(Built {
        folder: out.to_path_buf(),
        name: service.name,
        computers: service.computers,
    })
}

fn holds(program: &[u8], text: &[u8]) -> bool {
    program.windows(text.len()).any(|part| part == text)
}

fn judged(folder: &Path, publisher_did: &str) -> Result<Service> {
    let bundle = crate::stage_cmd::staged_bundle(folder)?;
    let admitted = crate::bundle_admission::admit_bundle_manifest(&bundle)?;
    Service::of(&bundle, &admitted, publisher_did)?.context(say!("server.this_is_not_a_service"))
}

/// The programs in a bundle of the same service from another computer.
fn programs_of(
    folder: &Path,
    project: &Project,
    publisher_did: &str,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let bundle = crate::stage_cmd::staged_bundle(folder)?;
    let entry = bundle.entry("capsule.json").context("no manifest")?;
    let found: serde_json::Value = serde_json::from_slice(entry)?;
    let entrypoint = found["entrypoint"].as_str().unwrap_or_default();
    ensure!(
        found == project.manifest(publisher_did, entrypoint)?,
        say!("server.folder_is_another_service_or_another_version"),
        folder = folder.display()
    );
    let mut programs = BTreeMap::new();
    for computer in judged(folder, publisher_did)?.computers {
        let path = format!("{PROGRAMS}{computer}/{}", project.name);
        let program = bundle.entry(&path).context("a program is missing")?;
        programs.insert(computer, program.to_vec());
    }
    Ok(programs)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;

    /// The starter's program, compiled for this computer.
    pub(crate) fn starter_program(dir: &Path, change: impl Fn(String) -> String) -> Vec<u8> {
        use elastos_common::test_process::TestCommand as _;
        let src = dir.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join("main.rs"),
            change(include_str!("service_kit/main.rs.in").into()),
        )
        .unwrap();
        fs::write(src.join("home.rs"), include_str!("service_kit/home.rs.in")).unwrap();
        let out = dir.join("starter");
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let made = Command::new(rustc)
            .args(["--edition", "2021", "-O", "-D", "warnings", "-o"])
            .arg(&out)
            .arg(src.join("main.rs"))
            .test_output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        fs::read(out).unwrap()
    }

    /// A bundle of this maker, with `program` in it for this computer.
    pub(crate) fn bundle(
        folder: &Path,
        publisher_did: &str,
        (name, version): (&str, &str),
        program: &[u8],
        change: impl FnOnce(&mut serde_json::Value),
    ) -> PathBuf {
        let here = crate::setup::detect_platform();
        let mut project = project(name);
        project.version = version.into();
        let mut manifest = project
            .manifest(publisher_did, &format!("{PROGRAMS}{here}/{name}"))
            .unwrap();
        change(&mut manifest);
        let place = folder.join(PROGRAMS).join(&here);
        fs::create_dir_all(&place).unwrap();
        fs::write(place.join(name), program).unwrap();
        fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
        folder.to_path_buf()
    }

    fn project(name: &str) -> Project {
        let dir = tempfile::tempdir().unwrap();
        Project::read(&init(dir.path(), name).unwrap()).unwrap()
    }

    #[test]
    fn a_new_project_is_one_that_home_takes() {
        let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let project = project("notes");
        let key = publisher_key::open_publisher_key(home.path()).unwrap();
        let here = crate::setup::detect_platform();
        let program = starter_program(dir.path(), |code| code);
        assert_eq!(made_for(&program), Some(here.as_str()));
        let folder = dir.path().join("bundle");
        bundle(&folder, key.did(), ("notes", "0.1.0"), &program, |_| {});
        let entrypoint = format!("{PROGRAMS}{here}/notes");
        let service = judged(&folder, key.did()).unwrap();
        assert_eq!(service.name, full_name(key.did(), "notes").unwrap());
        assert_eq!(service.program_here().unwrap(), entrypoint);
        // The same bundle of another computer is told apart from another version.
        assert_eq!(programs_of(&folder, &project, key.did()).unwrap().len(), 1);
        let mut newer = project;
        newer.version = "0.2.0".into();
        let refused = programs_of(&folder, &newer, key.did()).unwrap_err();
        assert!(refused.to_string().contains("another version"), "{refused}");
    }

    #[test]
    fn an_interrupted_save_keeps_the_last_note_after_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        starter_program(dir.path(), |code| code);
        let ask = |question: serde_json::Value| -> anyhow::Result<serde_json::Value> {
            // Limit only this child. A long note runs out of space after a short write.
            let mut child = Command::new("sh")
                .args(["-c", "trap '' XFSZ && ulimit -f 1 && exec ./starter"])
                .current_dir(dir.path())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()?;
            let init = json!({"op":"init","config":{"base_path":dir.path()}});
            let input = format!("{init}\n{question}\n").into_bytes();
            let out = elastos_common::test_process::finish(&mut child, Some(input))?;
            assert!(out.status.success());
            let lines = String::from_utf8(out.stdout)?;
            Ok(serde_json::from_str(lines.lines().nth(1).unwrap())?)
        };
        let save = |text: &str| ask(json!({"op":"remember","text":text}));
        let read = || ask(json!({"op":"recall"}));
        assert_eq!(save("first")?["status"], "ok");
        for _ in 0..2 {
            assert_eq!(save(&"x".repeat(8192))?["status"], "error");
            assert_eq!(read()?["data"]["text"], "first");
        }
        assert_eq!(save("last")?["status"], "ok");
        assert_eq!(read()?["data"]["text"], "last");
        // Fail only the sync that commits the new note by clearing the copy.
        starter_program(dir.path(), |code| {
            code.replace(
                ".sync_all()",
                r#".sync_all().and_then(|()| {
                    if copy.metadata()?.len() == 0 {
                        Err(io::Error::other("copy sync failed"))
                    } else {
                        Ok(())
                    }
                })"#,
            )
        });
        let failed = save("next")?;
        assert_eq!(failed["status"], "error");
        assert_eq!(failed["message"], "copy sync failed");
        Ok(())
    }

    /// The starter's own reading and writing of JSON, against another one.
    #[test]
    fn the_starter_answers_as_home_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        starter_program(dir.path(), |code| code);
        let text = "a \"note\"\\ with\nlines, \u{1f4dd} and \u{e4}\u{1}";
        fs::create_dir(dir.path().join("empty")).unwrap();
        let broken = dir.path().join("broken");
        fs::create_dir_all(broken.join("note.txt")).unwrap();
        let questions = [
            json!({"op": "init", "config": {"base_path": dir.path(), "extra": [1, -2.5e3, null, true, {}]}}),
            json!({"op": "remember", "text": text}),
            json!({"op": "recall"}),
            json!({"op": "remember"}),
            json!({"op": "other"}),
            json!({"op": "init", "config": {"base_path": broken}}),
            json!({"op": "recall"}),
            json!({"op": "init", "config": {"base_path": dir.path().join("empty")}}),
            json!({"op": "recall"}),
            json!({"op": "shutdown"}),
        ];
        let mut child = Command::new(dir.path().join("starter"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = String::new();
        for question in &questions {
            lines.push_str(&format!("{question}\n"));
        }
        let said =
            elastos_common::test_process::finish(&mut child, Some(lines.into_bytes())).unwrap();
        assert!(said.status.success());
        let said = String::from_utf8(said.stdout).unwrap();
        let said: Vec<serde_json::Value> = said
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(said.len(), questions.len());
        assert_eq!(said[0], json!({"status": "ok", "data": {}}));
        assert_eq!(
            said[1],
            json!({"status": "ok", "data": {"remembered": true}})
        );
        assert_eq!(said[2], json!({"status": "ok", "data": {"text": text}}));
        assert_eq!(said[3]["message"], "There is no text.");
        assert_eq!(said[4]["status"], "error");
        assert_eq!(said[6]["status"], "error");
        assert_eq!(said[8], json!({"status": "ok", "data": {"text": ""}}));
        assert_eq!(said[9]["status"], "ok");
    }

    #[test]
    fn a_name_that_no_service_can_have_makes_no_project() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["", "Notes", "a/b", "-a", "a--b", "../a"] {
            assert!(init(dir.path(), name).is_err(), "{name:?}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
