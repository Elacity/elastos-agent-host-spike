//! The closed processes that parts run in (`elastos-abilities`): the same worker
//! that runs every app (`elastos-component-worker`). Home sends it the program
//! and one call at a time, answers what the program wants meanwhile, and never
//! compiles or runs a part itself.

use std::path::Path;
use std::sync::{Arc, Mutex};

use elastos_abilities::sandbox::{Answer, Ask, Done, Work};
use elastos_abilities::{fingerprint, Boxes};

use crate::worker_load_home::{answering_workers, AnswerKind, Answered, Answers, Workers};

/// Processes that wait for the next call of the program they hold.
const MOST_WAITING: usize = 4;

pub(crate) struct PartBoxes {
    workers: Arc<Workers>,
    runtime: tokio::runtime::Handle,
    /// By the fingerprint of the program, the one used last at the end.
    waiting: Mutex<Vec<(String, Answers)>>,
}

impl PartBoxes {
    /// Call it inside the async runtime. The calls come from other threads.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            workers: answering_workers(data_dir, true),
            runtime: tokio::runtime::Handle::current(),
            waiting: Mutex::default(),
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<(String, Answers)>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Boxes for PartBoxes {
    fn run(
        &self,
        program: &[u8],
        work: Work,
        home: &mut dyn FnMut(Ask) -> Option<Answer>,
    ) -> Result<Done, String> {
        let key = fingerprint(program);
        let known = {
            let mut waiting = self.waiting();
            let at = waiting.iter().position(|(held, _)| *held == key);
            at.map(|at| waiting.remove(at).1)
        };
        // A part that is at work, or one that turned to itself through others,
        // never waits for itself: each call has a process to itself.
        let answers = match known {
            Some(answers) => answers,
            None => {
                let workers = self.workers.clone();
                let started = workers.answers(AnswerKind::Part, program.to_vec());
                let started = self.runtime.block_on(started);
                started.map_err(|error| format!("it has no process to run in: {error:#}"))?
            }
        };
        let question = serde_json::to_vec(&work).map_err(|error| error.to_string())?;
        // What Home gives can be another part's work, so this thread does it,
        // outside of the async runtime.
        let asked = answers.ask_blocking(&self.runtime, question, &mut |wish| {
            let wish = serde_json::from_slice(&wish).ok()?;
            serde_json::to_vec(&home(wish)?).ok()
        });
        let answered = asked.map_err(|error| format!("it has no process to run in: {error:#}"))?;
        let mut waiting = self.waiting();
        if waiting.len() >= MOST_WAITING {
            waiting.remove(0);
        }
        waiting.push((key, answers));
        drop(waiting);
        match answered {
            Answered::Said(done) => serde_json::from_slice(&done)
                .map_err(|_| "its process gave an answer that means nothing".into()),
            Answered::Broke(why) => Err(why),
        }
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests {
    use super::*;
    use crate::worker_load_installed_tests::{install_worker, worker_binary};
    use elastos_abilities::{Abilities, NoWay};
    use serde_json::Map;
    use std::process::Command;

    /// The programs of the example with the cameras, as its maker builds them.
    fn camera(name: &str) -> Vec<u8> {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/cameras");
        let target = std::env::current_exe().unwrap();
        let target = target.with_file_name("cameras-for-ability-boxes");
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args(["build", "--release", "--locked"]);
        cargo.args(["--target", "wasm32-unknown-unknown", "--manifest-path"]);
        cargo.arg(example.join("Cargo.toml"));
        cargo.env("CARGO_TARGET_DIR", &target);
        for flags in [
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
        ] {
            cargo.env_remove(flags);
        }
        assert!(cargo.status().unwrap().success());
        let built = target.join("wasm32-unknown-unknown/release");
        let core = std::fs::read(built.join(format!("{name}.wasm"))).unwrap();
        let encoder = wit_component::ComponentEncoder::default();
        let encoder = encoder.module(&core).unwrap();
        encoder.validate(true).encode().unwrap()
    }

    /// An app turns to three cameras. Each program runs in a process of its own,
    /// and what one wants from another goes through Home. One of them never ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn parts_work_together_and_none_of_them_runs_in_home() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let folder = home.join("abilities");
        let boxes = || PartBoxes::new(&home);
        let open = || {
            let (on, trust) = (Box::new(|| Ok(())), Box::new(|_: &str, _: &str| Ok(())));
            Abilities::open(&folder, on, trust, Box::new(NoWay), Box::new(boxes())).unwrap()
        };
        let before = open();
        let add = |parts: Abilities, name: &'static str| {
            let program = camera(name);
            tokio::task::spawn_blocking(move || {
                let added = parts.add(name, &program, "did:key:zTheMaker", None);
                (parts, added)
            })
        };
        // Without the closed process no part is even looked at.
        let (_, refused) = add(before, "wall").await.unwrap();
        let why = refused.err().unwrap();
        assert!(why.contains("no process to run in"), "{why}");

        install_worker(&home, worker_binary());
        let mut parts = open();
        for name in ["wall", "drawn", "stuck"] {
            let (same, added) = add(parts, name).await.unwrap();
            added.unwrap();
            parts = same;
        }
        // What is no part is told as such, in words for its owner.
        let not_one = tokio::task::spawn_blocking(move || {
            let added = parts.add("none", b"\0asm\x01\0\0\0", "did:key:zTheMaker", None);
            (parts, added.err().unwrap())
        });
        let (parts, why) = not_one.await.unwrap();
        assert!(why.contains("no program that Home can run"), "{why}");

        let parts = Arc::new(parts);
        let shown = tokio::task::spawn_blocking(move || {
            for camera in ["Broken camera", "Drawn camera"] {
                let app = "app:wall".parse().unwrap();
                parts.allow(&app, camera, None, None, None).unwrap();
            }
            let given = parts.try_it("Camera wall", "camera-wall", "show", &Map::new());
            elastos_abilities::sheet::to_json(&given.unwrap())
        });
        let shown = shown.await.unwrap();
        let text = shown.values().find_map(|value| {
            let text = value.as_str()?;
            text.starts_with("1: ").then(|| text.to_string())
        });
        assert_eq!(
            text.as_deref(),
            Some("1: Camera 1, no picture; 2: Camera 2, a picture")
        );
    }
}
