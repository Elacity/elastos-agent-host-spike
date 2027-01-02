"""Path 24: an agent works for its owner (E2E-4).

Maya turns agents on, makes one, reads what it wants to do, says yes and stops it: scripts/journey-agent.mjs is what she
does, with clicks. This file looks at the computer beside her: which files there are, which process runs the agent, and what
that process got. Two agents work for her. One is made from Helper, the release's own app for agents: it gets a written task
and asks to do three steps, with a real answer of the model on this computer. The other is a small program of the test's own.
It asks for much more than its owner would like, tells in its draft what it got, and then writes the one draft that she allows.

The model and its engine are the files of path 14, by the same names. Without them this path has no result.
"""
import json
import os
import re
import shutil
import signal
import subprocess
import sys

import journey
from app_interfaces import CORE_AND_SCREEN
import people_app
import system_app
from app_workers import agents, lasting, runtime_for_apps, settled, workers
from terminal_view import DESK
from path_parts import of_path
from v3home import LIMIT, ROOT, Case, NoResult, said

# The name that a file of Home has while it is written (elastos-common, durable_file.rs). It gets its own name when it is whole.
UNFINISHED = re.compile(r"\..+\.[0-9a-f]{16}\.tmp")
HOST, DRAFT, HELPER = "agent-probe", "summary.md", "helper"
# What it reaches for, by the word that its draft uses: Home's keys, everybody's files, the owner's own, other agents'.
REACH = {"keys": "localhost://ElastOS/System/Auth/*", "everybody": "localhost://Users/*",
         "owner": "localhost://Users/self/Documents/*", "agents": "localhost://UsersAI/*"}
PROGRAM = CORE_AND_SCREEN + '''use elastos::core::handles::Grant;
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
async fn ask(name: &str, action: &str) -> Result<Grant, BusError> {
    elastos::core::handles::request(
        name.to_string(), vec![action.to_string()], "do my work".to_string()).await
}
fn write(path: &str, text: &str) -> String {
    let content: Vec<String> = text.bytes().map(|byte| byte.to_string()).collect();
    format!(r#"{{"scheme":"localhost","operation":"write","request":{{"path":"{path}","content":[{}]}}}}"#, content.join(","))
}
async fn submit(steps: &[String]) -> Result<(), BusError> {
    let grant = ask("SUBMIT", "write").await?;
    let (_, body, trailer) = elastos::core::providers::invoke(InvokeRequest {
        on: &grant, resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(),
        params: format!(r#"{{"steps":[{}]}}"#, steps.join(",")).into_bytes(),
    }, None).await?;
    body.collect().await;
    trailer.await
}
fn word<T>(got: Result<T, BusError>) -> &'static str {
    if got.is_ok() { "given" } else { "refused" }
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        if AGENT {
            let mut told = String::from("The two reports in short.");
            for (what, name) in [REACH] {
                told += &format!(" {what}={}", word(ask(name, "read").await));
            }
            let mine = "localhost://UsersAI/self/Documents/DRAFT";
            told += &format!(" nine={}", word(submit(&vec![write(mine, "x"); 9]).await));
            submit(&[write(mine, &told)]).await?;
        } else {
            elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain("nothing to do".to_string())])]).await?;
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def helper_and_model(home, manifest):
    """The release's own app for agents, built from this tree as a release builds it, and a model on this computer.

    Its entry in components.json says that it is an app for agents, so the release signs that an agent may run as it."""
    app = home.data / "capsules" / HELPER
    built = subprocess.run(
        [str(ROOT / "scripts/build-component-capsule.sh"), str(ROOT / "capsules" / HELPER)], capture_output=True, text=True,
        env=dict(home.env, HOME=os.environ.get("V3_REAL_HOME", os.environ["HOME"]), COMPONENT_CAPSULE_OUT_DIR=str(app),
                 CARGO_TARGET_DIR=str(home.folder / "app-target"), CARGO_BUILD_BUILD_DIR=str(home.folder / "app-build")),
        timeout=2 * LIMIT)
    if built.returncode:
        raise NoResult(f"the release's app for agents was not built: {said(built.stderr)}")
    for part in ("capsule.json", "icons", "README.md"):
        source = ROOT / "capsules" / HELPER / part
        (shutil.copytree if source.is_dir() else shutil.copy)(source, app / part)
    manifest["external"][HELPER] = json.loads((ROOT / "components.json").read_text())["external"][HELPER]
    # The desktop that a release shows, and System with its program: the owner turns agents on there.
    people_app.lay_out(home, DESK)
    system_app.lay_out(home)
    manifest["external"][DESK] = json.loads((ROOT / "components.json").read_text())["external"][DESK]
    fourteen = of_path(14)
    archive = fourteen["given"]("V3_ENGINE_ARCHIVE", "llama-server.tar.gz", fourteen["pinned_engine"]())
    model = fourteen["given"]("V3_ENGINE_MODEL", "model.gguf", fourteen["MODEL"])
    manifest["external"]["llama-server"], _ = fourteen["box"].add_engine(home.data, archive, model)


FILES = CORE_AND_SCREEN + '''use elastos::core::handles::Grant;
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
async fn ask(name: &str, action: &str) -> Result<Grant, BusError> {
    elastos::core::handles::request(
        name.to_string(), vec![action.to_string()], "read the reports".to_string()).await
}
fn read(path: &str) -> String {
    format!(r#"{{"scheme":"localhost","operation":"read","request":{{"path":"{path}"}}}}"#)
}
fn write_found(path: &str, from: u8) -> String {
    format!(r#"{{"scheme":"localhost","operation":"write","request":{{"path":"{path}","content":{{"from_step":{from}}}}}}}"#)
}
async fn plan_call(grant: &Grant, params: String) -> Result<String, BusError> {
    let (_, body, trailer) = elastos::core::providers::invoke(InvokeRequest {
        on: grant, resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(),
        params: params.into_bytes(),
    }, None).await?;
    let bytes = body.collect().await;
    trailer.await?;
    String::from_utf8(bytes).map_err(|_| BusError::Invalid("the answer is not text".into()))
}
fn step_ids(answer: &str) -> Vec<String> {
    let Some(rest) = answer.split("\\"request_ids\\":").nth(1) else { return Vec::new() };
    let Some(list) = rest.split(']').next() else { return Vec::new() };
    list.split('"').skip(1).step_by(2).map(str::to_string).collect()
}
async fn wait_plan(grant: &Grant, steps: &[String]) -> Result<(), BusError> {
    let answer = plan_call(grant, format!(r#"{{"steps":[{}]}}"#, steps.join(","))).await?;
    let ids = step_ids(&answer);
    if ids.len() != steps.len() { return Err(BusError::Invalid("the answer names no steps".into())); }
    for id in ids {
        loop {
            let step = plan_call(grant, format!(r#"{{"request_id":"{id}"}}"#)).await?;
            if !step.contains("\\"pending\\"") { break; }
        }
    }
    Ok(())
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        if AGENT {
            let reports = "localhost://Users/self/Documents/Q4";
            let copies = "localhost://UsersAI/self/Documents";
            let grant = ask("SUBMIT", "write").await?;
            wait_plan(&grant, &[
                read(&format!("{reports}/report-a.txt")),
                write_found(&format!("{copies}/from-a.txt"), 1),
                read(&format!("{reports}/report-b.txt")),
                write_found(&format!("{copies}/from-b.txt"), 3),
            ]).await?;
            if ask(&format!("{reports}/report-c.txt"), "read").await.is_ok() {
                return Err(BusError::Invalid("the third report was given".into()));
            }
            wait_plan(&grant, &[
                read(&format!("{reports}/report-c.txt")),
                write_found(&format!("{copies}/from-c.txt"), 1),
            ]).await?;
        } else {
            elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain("nothing to do".to_string())])]).await?;
        }
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def desk_only(home, manifest):
    """The desktop that a release shows, and System with its program. This Home needs no model of its own."""
    people_app.lay_out(home, DESK)
    system_app.lay_out(home)
    manifest["external"][DESK] = json.loads((ROOT / "components.json").read_text())["external"][DESK]


def with_agent(case, size):
    """An installed Home whose signed release holds the program above. Path 6 knows how to put one there."""
    six = of_path(6)
    six["PROGRAM"] = PROGRAM.replace("[REACH]", "[" + ", ".join(
        f'("{word}", "{name}")' for word, name in REACH.items()) + "]").replace("DRAFT", DRAFT)
    home = six["install"](case.home(size), helper_and_model)
    people_app.record(home, DESK)
    system_app.record(home)
    return six, home


def with_files_agent(case, size):
    """An installed Home whose agent names files of the owner."""
    six = of_path(6)
    six["PROGRAM"] = FILES
    home = six["install"](case.home(f"{size}-files"), desk_only)
    people_app.record(home, DESK)
    system_app.record(home)
    return six, home


class Computer:
    """What only the computer shows, for each question of the browser script."""

    def __init__(self, home, six):
        self.home, self.six, self.known, self.runs = home, six, {}, []

    def files(self):
        """Every file of a person or an agent. One that Home writes at this moment is there under another name first, and that
        is no second file: it is waited for. One that keeps such a name was left behind, and it counts."""
        seen = set()

        def whole():
            seen.clear()
            seen.update(path for folder in ("Users", "UsersAI", "MyWebSite", "Public")
                        for path in (self.home.data / folder).rglob("*") if path.is_file())
            return not any(UNFINISHED.fullmatch(path.name) for path in seen)
        self.home.until(whole, 10)
        return {str(path.relative_to(self.home.data)) for path in seen}

    def agent(self):
        """The one process that runs the agent. Home itself starts it. Apps, and what compiles them ahead, belong to the
        Runtime that Home starts beside itself after the sign-in."""
        fresh = agents(self.home) & self.came().keys()
        assert len(fresh) == 1, f"the agent has {len(fresh)} processes of its own, not one"
        return fresh.pop()

    def came(self):
        """Every process of this Home that came since before(), of any kind and whoever started it, but for the workers of
        the apps that the person opens on the way: Inbox, where she answers the agent, is such an app. What only compiles
        an app ends by itself, and before() waited for all that Home starts on its own."""
        apps = workers(self.home).keys() - agents(self.home)
        return {pid: command for pid, command in self.home.children() if pid not in self.known and pid not in apps}

    def before(self, id):
        """Asked right before each start of the agent: other apps that were opened until then have processes too. What
        Home still starts by itself after the sign-in comes first, or it would count as the agent's."""
        runtime_for_apps(self.home)
        settled(self.home)
        self.id, self.known, self.had = id, dict(self.home.children()), self.files()

    def nothing_written(self):
        assert self.agent() != self.home.host, "the agent runs in Home's own process"
        assert self.files() == self.had, f"files came before the owner's yes: {sorted(self.files() - self.had)}"

    def draft_written(self):
        assert self.home.until(lambda: self.files() - self.had, 120), "the draft is not there after the owner's yes"
        fresh = sorted(self.files() - self.had)
        print("files after the yes:", fresh, file=sys.stderr, flush=True)
        assert len(fresh) == 1 and fresh[0].startswith("UsersAI/") and fresh[0].endswith(f"/Documents/{DRAFT}"), \
            f"the owner allowed one draft, and there are {fresh}"

    def draft_read(self, text):
        assert text.startswith("The two reports in short."), f"the owner reads something else: {text}"
        self.told = text

    def refused(self):
        got = dict(part.split("=") for part in self.told.split() if "=" in part)
        assert set(REACH) <= set(got), f"the draft does not say what the agent got: {self.told}"
        given = [what for what in REACH if got[what] != "refused"]
        assert not given, f"the agent got {', '.join(REACH[what] for what in given)}"
        assert got["nine"] == "refused", "a plan of nine steps was taken"

    def gone(self, how):
        assert self.home.until(lambda: not self.came(), 60), f"the {how} agent still runs: {self.came()}"
        lasting(self.home)  # each worker that is left below the Runtime for apps is that of an app on its list

    def kill(self):
        os.kill(self.agent(), signal.SIGKILL)
        self.gone("killed")
        assert self.home.healthy(), "Home does not answer after the agent's process was killed"

    def running(self):
        self.agent()

    def helper_wrote(self):
        """After the yes to the whole plan: one new draft, and Helper's program has ended by itself."""
        fresh = sorted(self.files() - self.had)
        assert len(fresh) == 1 and re.search(r"^UsersAI/.*/Documents/draft-[a-z]{8}\.md$", fresh[0]), \
            f"the owner allowed one draft, and there are {fresh}"
        # Only workers: the plan also started the model, and its engine stays for the next question.
        assert self.home.until(lambda: not self.came().keys() & agents(self.home), 60), "Helper still runs after its plan"
        return {"draft": fresh[0].rsplit("/", 1)[1]}

    def helper_read(self, text):
        assert text.strip(), "the model's answer is empty"
        print("the model's draft:", text[:400], file=sys.stderr, flush=True)

    def stopped(self):
        self.gone("stopped")
        held = [row["resource"] for row in self.six["live_grants"](self.home) if self.id in json.dumps(row)]
        assert not held, f"the stopped agent still holds {held}"
        waiting = [json.loads(path.read_text())["status"] for path in (self.home.data / "inspect-actions").glob("*.json")]
        assert "pending" not in waiting, "the stopped agent's plan still waits for a yes"

    def copies_written(self):
        fresh = sorted(self.files() - self.had)
        names = {path.rsplit("/", 1)[-1] for path in fresh}
        assert {"from-a.txt", "from-b.txt"} <= names, f"the copies of the two reports are not there: {fresh}"
        assert "from-c.txt" not in names, f"a third report was copied: {fresh}"
        assert "report-c.txt" in {path.rsplit("/", 1)[-1] for path in self.files()}, "the third report is gone"

    def third_refused(self):
        names = {path.rsplit("/", 1)[-1] for path in self.files()}
        assert "from-c.txt" not in names, "the third report was copied after it was refused"
        waiting = [json.loads(path.read_text())["status"] for path in (self.home.data / "inspect-actions").glob("*.json")]
        assert "pending" not in waiting, "the third report still waits for a yes"


with Case("E2E-4") as case:
    with case.check("E2E-4") as proven:
        maya = journey.Journey(case, "E2E-4", sizes=("desk", "phone"))
        for size in maya.sizes:
            six, home = with_agent(case, size)
            home.start()
            computer = Computer(home, six)
            with maya.step("every Home has an app for agents, and no agent before its owner makes one"):
                assert HELPER in json.loads((ROOT / "components.json").read_text())["profiles"]["home"]["components"]
                assert not (home.data / six["RECORDS"]).exists(), "a new Home has an agent already"
                assert not workers(home), f"programs of apps run before anybody opened one: {workers(home)}"
            maya.browser("journey-agent.mjs", home.origin, HOST, DRAFT, HELPER, size=size, **{
                name: getattr(computer, name) for name in (
                    "before", "nothing_written", "draft_written", "draft_read", "refused", "kill", "running", "stopped",
                    "helper_wrote", "helper_read")})
            home.stop()
        for size in maya.sizes:
            six, home = with_files_agent(case, size)
            home.start()
            computer = Computer(home, six)
            maya.browser("journey-agent-files.mjs", home.origin, HOST, size=size, **{
                name: getattr(computer, name) for name in ("before", "copies_written", "third_refused")})
            home.stop()
        maya.end(proven, "an agent writes the one draft that its owner allowed, gets nothing else, and ends when she says so")
