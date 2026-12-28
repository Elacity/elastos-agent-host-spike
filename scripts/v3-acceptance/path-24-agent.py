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
from app_workers import runtime_for_apps, settled, workers
from path_parts import of_path
from v3home import LIMIT, ROOT, Case, NoResult, NotConnected, said, table_of_processes

HOST, DRAFT, HELPER = "agent-probe", "summary.md", "helper"
# What it reaches for, by the word that its draft uses: Home's keys, everybody's files, the owner's own, other agents'.
REACH = {"keys": "localhost://ElastOS/System/Auth/*", "everybody": "localhost://Users/*",
         "owner": "localhost://Users/self/Documents/*", "agents": "localhost://UsersAI/*"}
PROGRAM = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn ask(name: &str, action: &str) -> Result<String, BusError> {
    let grant = elastos::bus::capabilities::request(
        name.to_string(), vec![action.to_string()], "do my work".to_string()).await?;
    Ok(grant.id)
}
fn write(path: &str, text: &str) -> String {
    let content: Vec<String> = text.bytes().map(|byte| byte.to_string()).collect();
    format!(r#"{{"scheme":"localhost","operation":"write","request":{{"path":"{path}","content":[{}]}}}}"#, content.join(","))
}
async fn submit(steps: &[String]) -> Result<(), BusError> {
    let grant = ask("SUBMIT", "write").await?;
    let (_, body, trailer) = elastos::bus::providers::invoke(InvokeRequest {
        resource: "SUBMIT".to_string(), operation: "submit_agent_plan".to_string(),
        grant: Some(grant), params: format!(r#"{{"steps":[{}]}}"#, steps.join(",")).into_bytes(),
    }, None).await?;
    body.collect().await;
    trailer.await
}
fn word<T>(got: Result<T, BusError>) -> &'static str {
    if got.is_ok() { "given" } else { "refused" }
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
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
            elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain("nothing to do".to_string())])]).await?;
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
    fourteen = of_path(14)
    archive = fourteen["given"]("V3_ENGINE_ARCHIVE", "llama-server.tar.gz", fourteen["pinned_engine"]())
    model = fourteen["given"]("V3_ENGINE_MODEL", "model.gguf", fourteen["MODEL"])
    manifest["external"]["llama-server"], _ = fourteen["box"].add_engine(home.data, archive, model)


def with_agent(case):
    """An installed Home whose signed release holds the program above. Path 6 knows how to put one there."""
    six = of_path(6)
    six["PROGRAM"] = PROGRAM.replace("[REACH]", "[" + ", ".join(
        f'("{word}", "{name}")' for word, name in REACH.items()) + "]").replace("DRAFT", DRAFT)
    return six, six["install"](case.home(), helper_and_model)


class Computer:
    """What only the computer shows, for each question of the browser script."""

    def __init__(self, home, six):
        self.home, self.six, self.known, self.runs = home, six, {}, []

    def files(self):
        return {str(path.relative_to(self.home.data)) for folder in ("Users", "UsersAI", "MyWebSite", "Public")
                for path in (self.home.data / folder).rglob("*") if path.is_file()}

    def agent(self):
        """The one process that runs the agent. Home itself starts it. Apps, and what compiles them ahead, belong to the
        Runtime that Home starts beside itself after the sign-in."""
        rows, ours = table_of_processes(), workers(self.home)
        fresh = {pid for pid in self.came() if pid in ours and rows.get(pid, (0, ""))[0] == self.home.host}
        assert len(fresh) == 1, f"the agent has {len(fresh)} processes of its own, not one"
        return fresh.pop()

    def came(self):
        """Every process of this Home that came since before(), of any kind and whoever started it. What only compiles an
        app ends by itself, and before() waited for all that Home starts on its own."""
        return {pid: command for pid, command in self.home.children() if pid not in self.known}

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

    def kill(self):
        os.kill(self.agent(), signal.SIGKILL)
        assert self.home.until(lambda: not self.came(), 60), f"the killed agent still runs: {self.came()}"
        assert self.home.healthy(), "Home does not answer after the agent's process was killed"

    def running(self):
        self.agent()

    def helper_wrote(self):
        """After the yes to the whole plan: one new draft, and Helper's program has ended by itself."""
        fresh = sorted(self.files() - self.had)
        assert len(fresh) == 1 and re.search(r"^UsersAI/.*/Documents/draft-[a-z]{8}\.md$", fresh[0]), \
            f"the owner allowed one draft, and there are {fresh}"
        # Only workers: the plan also started the model, and its engine stays for the next question.
        assert self.home.until(lambda: not self.came().keys() & workers(self.home).keys(), 60), "Helper still runs after its plan"
        return {"draft": fresh[0].rsplit("/", 1)[1]}

    def helper_read(self, text):
        assert text.strip(), "the model's answer is empty"
        print("the model's draft:", text[:400], file=sys.stderr, flush=True)

    def stopped(self):
        assert self.home.until(lambda: not self.came(), 60), f"the stopped agent still runs: {self.came()}"
        held = [row["resource"] for row in self.six["live_grants"](self.home) if self.id in json.dumps(row)]
        assert not held, f"the stopped agent still holds {held}"
        waiting = [json.loads(path.read_text())["status"] for path in (self.home.data / "inspect-actions").glob("*.json")]
        assert "pending" not in waiting, "the stopped agent's plan still waits for a yes"


with Case("E2E-4") as case:
    with case.check("E2E-4") as proven:
        six, home = with_agent(case)
        home.start()
        maya, computer = journey.Journey(case, "E2E-4"), Computer(home, six)
        with maya.step("every Home has an app for agents, and no agent before its owner makes one"):
            assert HELPER in json.loads((ROOT / "components.json").read_text())["profiles"]["home"]["components"]
            assert not (home.data / six["RECORDS"]).exists(), "a new Home has an agent already"
            assert not workers(home), f"programs of apps run before anybody opened one: {workers(home)}"
        maya.browser("journey-agent.mjs", home.origin, HOST, DRAFT, HELPER, **{
            name: getattr(computer, name) for name in (
                "before", "nothing_written", "draft_written", "draft_read", "refused", "kill", "running", "stopped",
                "helper_wrote", "helper_read")})
        with maya.step("the plan reads two reports of the owner"):
            raise NotConnected("an agent reads only its own folder, so a plan cannot name the owner's own files")
        maya.end(proven, "an agent writes the one draft that its owner allowed, gets nothing else, and ends when she says so")
